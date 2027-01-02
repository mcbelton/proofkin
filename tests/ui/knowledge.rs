// The tests of knowledge: topics, importing, editing and sharing them, skills, plan lessons and
// the owner's decisions.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

fn found_file(id: &str, label: &str, text: &str, protection: &str) -> Value {
    serde_json::json!({
        "id": id,
        "markdown": text,
        "entityType": "file",
        "contentProtection": protection,
        "sensitivityLabel": { "displayName": label },
        "relevanceScore": 0.5,
    })
}

async fn import_workiq(port: u16, token: Option<&str>, body: Value) -> Response {
    let host = format!("127.0.0.1:{port}");
    let body = body.to_string();
    request(
        port,
        "POST",
        "/api/kb/import/workiq",
        &host,
        token,
        Some(&body),
    )
    .await
}

#[tokio::test]
async fn the_workiq_import_route_saves_a_marked_topic_and_needs_replace_to_overwrite() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", "Launch is in May.", "allowed"),
            found_file("f2", "Confidential", "Budget is four million.", "allowed"),
            found_file("f3", "General", "Hidden.", "blocked"),
        ],
    )
    .await;
    let token = Some(token.as_str());

    let anonymous = import_workiq(port, None, serde_json::json!({})).await;
    assert_eq!(anonymous.status, 401, "token-guarded");

    let body = serde_json::json!({ "topic": "launch", "query": "the launch", "from": "files" });
    let done = import_workiq(port, token, body).await;
    assert_eq!(done.status, 200, "{}", done.body);
    let answer = done.json();
    assert_eq!(answer["topic"], "launch");
    assert_eq!(
        (answer["kept"].as_u64(), answer["withheld"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(
        answer["labels"],
        serde_json::json!(["Confidential", "General"])
    );
    let text = profile.knowledge().read("launch").unwrap();
    assert_eq!(
        proofkin::knowledge::parse_mark(&text),
        Some(vec!["Confidential".to_owned(), "General".to_owned()])
    );
    assert!(text.contains("query: the launch\n"), "{text}");
    assert!(text.contains("<!-- source: Work IQ retrieve -->"), "{text}");

    let again = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "launch", "query": "more" }),
    )
    .await;
    assert_eq!(again.status, 400);
    assert!(again.json()["error"].as_str().unwrap().contains("replace"));
    assert_eq!(profile.knowledge().read("launch").unwrap(), text);

    let replaced = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "launch", "query": "more", "replace": true }),
    )
    .await;
    assert_eq!(replaced.status, 200, "{}", replaced.body);
    let text = profile.knowledge().read("launch").unwrap();
    assert!(text.contains("query: more\n"), "{text}");

    let bad = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "x", "query": "q", "from": "slack" }),
    )
    .await;
    assert_eq!(bad.status, 400);
    assert!(bad.json()["error"].as_str().unwrap().contains("slack"));
    agent.shutdown().await;
}

#[tokio::test]
async fn the_workiq_import_route_writes_nothing_when_every_result_was_withheld() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![found_file("f1", "General", "Hidden.", "blocked")],
    )
    .await;
    let refused = import_workiq(
        port,
        Some(&token),
        serde_json::json!({ "topic": "launch", "query": "q" }),
    )
    .await;
    assert_eq!(refused.status, 400);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(
        error.contains("1 in all") && error.contains("blocked"),
        "{error}"
    );
    assert!(profile.knowledge().list().is_empty());
    agent.shutdown().await;
}

/// The web UI's API for the owner's knowledge beyond its scope (#1551) answers only with the
/// web UI's token: the delegated knowledge approvals setting, off by default, turns on and off;
/// the approvals plan steps wait for are listed, and an answer that can't be is refused in
/// plain words; the knowledge other people's agents shared here is listed, and what isn't there
/// can't be kept.
#[tokio::test]
async fn the_knowledge_approvals_api_answers_only_with_the_token_and_turns_delegation_on_and_off() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, path: &'static str, body: Option<Value>| {
        let (host, token) = (host.clone(), token.clone());
        let body = body.map(|body| body.to_string());
        async move { request(port, method, path, &host, Some(&token), body.as_deref()).await }
    };
    let setting = "/api/plans/delegate-knowledge";
    assert_eq!(
        call("GET", setting, None).await.json(),
        json!({ "enabled": false })
    );
    let on = r#"{"enabled":true}"#;
    let anonymous = request(port, "PUT", setting, &host, None, Some(on)).await;
    assert_eq!(anonymous.status, 401, "only with the token");
    let turned = call("PUT", setting, Some(json!({ "enabled": true }))).await;
    assert_eq!(turned.status, 200, "{}", turned.body);
    assert_eq!(turned.json(), json!({ "enabled": true }));
    assert!(profile.reload().unwrap().config.delegate_knowledge);
    call("PUT", setting, Some(json!({ "enabled": false }))).await;
    assert!(!profile.reload().unwrap().config.delegate_knowledge);

    let approvals = call("GET", "/api/knowledge/approvals", None).await;
    assert_eq!(approvals.json(), json!({ "approvals": [] }));
    let answer = "/api/knowledge/approvals/7";
    let anonymous = request(port, "POST", answer, &host, None, Some(r#"{"share":true}"#)).await;
    assert_eq!(anonymous.status, 401, "only with the token");
    for (body, status, said) in [
        (json!({ "share": true, "stop": true }), 400, "not both"),
        (
            json!({ "share": false, "widen": "#devboxes" }),
            400,
            "Only sharing it widens its scope",
        ),
        (json!({ "share": true }), 404, "There is no approval 7"),
    ] {
        let answered = call("POST", answer, Some(body)).await;
        assert_eq!(answered.status, status, "{}", answered.body);
        let error = answered.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(error.contains(said), "{error}");
    }

    let received = call("GET", "/api/knowledge/received", None).await;
    assert_eq!(received.json(), json!({ "received": [] }));
    let kept = call(
        "POST",
        "/api/knowledge/received/7",
        Some(json!({ "learn": true })),
    )
    .await;
    assert_eq!(kept.status, 400, "{}", kept.body);
    assert!(
        kept.body.contains("there is no received knowledge 7"),
        "{}",
        kept.body
    );
    let dropped = call("DELETE", "/api/knowledge/received/7", None).await;
    assert_eq!(dropped.status, 404, "{}", dropped.body);
    agent.shutdown().await;
}

/// The Knowledge page's API shows each topic's and each own skill's sharing scope with why it
/// has it (#1551), and changes it, and a topic's personal mark, only with the web UI's token:
/// a peers scope names its peers and squads, a topic marked personal is private until it gets
/// another scope, only the profile's own skills take a scope, and what can't be is refused in
/// plain words.
#[tokio::test]
async fn the_knowledge_api_shows_and_changes_each_topics_and_skills_sharing_scope() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let host = format!("127.0.0.1:{port}");
    let kb = profile.knowledge();
    kb.write("notes", "The API talks to Postgres.", "").unwrap();
    profile.skills().add("house-style", "Use tabs.").unwrap();
    let call = |method: &'static str, path: &'static str, body: Value| {
        let (host, token, body) = (host.clone(), token.clone(), body.to_string());
        async move { request(port, method, path, &host, Some(&token), Some(&body)).await }
    };
    let get = |path: &'static str| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            request(port, "GET", path, &host, Some(&token), None)
                .await
                .json()
        }
    };

    let ops = fresh_state(port, &token, "/api/ops").await;
    assert_eq!(
        ops["knowledge"][0]["sharing"],
        json!({ "scope": "own", "why": "default" })
    );
    assert_eq!(get("/api/kb/notes").await["sharing"]["scope"], "own");

    let path = "/api/scopes/topics/notes";
    let peers = json!({ "scope": "peers", "peers": ["@alice"], "squads": ["#devboxes"] });
    let body = peers.to_string();
    let anonymous = request(port, "PUT", path, &host, None, Some(&body)).await;
    assert_eq!(anonymous.status, 401, "only with the token");
    let changed = call("PUT", path, peers).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let shared = json!({
        "scope": "peers", "peers": ["alice"], "squads": ["devboxes"], "why": "chosen",
    });
    assert_eq!(changed.json()["sharing"], shared);
    assert_eq!(get(path).await["sharing"], shared);
    let personal = call("PUT", path, json!({ "personal": true })).await.json();
    assert_eq!(
        personal["sharing"],
        json!({ "scope": "private", "why": "personal", "personal": true })
    );
    let own = call("PUT", path, json!({ "scope": "own" })).await.json();
    assert_eq!(
        own["sharing"],
        json!({ "scope": "own", "why": "chosen", "personal": true })
    );
    for (body, said) in [
        (json!({ "scope": "peers" }), "name the peers or squads"),
        (
            json!({ "scope": "everyone" }),
            "a scope is private, own, peers or any",
        ),
        (json!({ "squads": ["devboxes"] }), "go with the scope peers"),
        (json!({}), "Give the topic a scope"),
    ] {
        let refused = call("PUT", path, body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(
            refused.json()["error"].as_str().unwrap().contains(said),
            "{}",
            refused.body
        );
    }
    let missing = call(
        "PUT",
        "/api/scopes/topics/missing",
        json!({ "scope": "own" }),
    )
    .await;
    assert_eq!(missing.status, 404);

    let listed = fresh_state(port, &token, "/api/skills").await;
    let skill = |name: &str| {
        listed["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(
        skill("house-style")["sharing"],
        json!({ "scope": "any", "why": "default" })
    );
    assert!(skill("code-review").get("sharing").is_none(), "built in");
    let path = "/api/scopes/skills/house-style";
    let private = call("PUT", path, json!({ "scope": "private" })).await;
    assert_eq!(private.status, 200, "{}", private.body);
    assert_eq!(
        get(path).await["sharing"],
        json!({ "scope": "private", "why": "chosen" })
    );
    let refused = call("PUT", path, json!({ "personal": true })).await;
    assert_eq!(refused.status, 400);
    let built_in = call(
        "PUT",
        "/api/scopes/skills/code-review",
        json!({ "scope": "own" }),
    )
    .await;
    assert_eq!(built_in.status, 400);
    assert!(
        built_in.body.contains("isn't a skill of your own"),
        "{}",
        built_in.body
    );
    let missing = call("PUT", "/api/scopes/skills/nope", json!({ "scope": "own" })).await;
    assert_eq!(missing.status, 404);
    agent.shutdown().await;
}

/// The Knowledge section imports from Microsoft 365: its button opens a dialog with the
/// topic, what to look for, where to look and whether to replace the topic, which says the
/// topic keeps where it came from, closes with Escape and Cancel, shows the route's answer or
/// error, and sends what the import route takes (by default all of Microsoft 365); the
/// knowledge list then has the topic, with its labels.
#[tokio::test]
async fn the_knowledge_section_imports_from_microsoft_365_through_a_dialog() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", "Launch is in May.", "allowed"),
            found_file("f2", "General", "Hidden.", "blocked"),
        ],
    )
    .await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let kb = at(r#"<section class="runs-panel" aria-labelledby="kb-h">"#);
    let section = &page[kb..kb + page[kb..].find("</section>").unwrap()];
    assert!(
        section.contains(
            r#"id="kb-import-btn" data-icon="download">Import from Microsoft 365</button>"#
        ),
        "{section}"
    );
    let start = at(r#"<dialog id="kb-import-dialog""#);
    let dialog = &page[start..start + page[start..].find("</dialog>").unwrap()];
    for words in [
        "<span>Topic name</span>",
        "<span>What to look for</span>",
        r#"maxlength="1000""#,
        "<legend>Where to look</legend>",
        "<span>Replace the topic if it exists</span>",
        "The topic keeps where it came from: Microsoft 365, with the sensitivity labels of what it",
        "it goes only to peers whose Microsoft 365 grant covers those labels",
        r#"<p class="small" id="kb-import-result" role="status"></p>"#,
        r#"<p class="form-error" id="kb-import-error" role="alert"></p>"#,
        r#"<button type="button" class="btn" id="kb-import-cancel">Cancel</button>"#,
        r#"<button type="submit" class="btn primary" id="kb-import-submit" data-icon="download">Import topic</button>"#,
    ] {
        assert!(dialog.contains(words), "{words}: {dialog}");
    }
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    assert!(guarded.contains("\"#kb-import-dialog\""), "{guarded}");
    let closes = concat!(
        r##"$("#kb-import-cancel").addEventListener("click", "##,
        r##"() => $("#kb-import-dialog").close());"##,
    );
    assert!(app.contains(closes), "Cancel doesn't close the dialog");
    // An element app.js looks up that isn't on the page stops it starting: the button is in
    // the Knowledge section, the rest in the dialog.
    let ids = regex::Regex::new(r##""#(kb-import[\w-]*)"##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 10, "{ids:?}");
    for id in ids.iter().filter(|id| *id != "kb-import-btn") {
        assert!(
            dialog.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't in the dialog"
        );
    }
    assert!(
        app.contains(r#"api("/api/kb/import/workiq""#),
        "the dialog doesn't import"
    );

    // What the dialog sends unless told otherwise: all of Microsoft 365, not replacing.
    let body = serde_json::json!({
        "topic": "launch",
        "query": "the launch",
        "from": "all",
        "replace": false,
    });
    let done = import_workiq(port, Some(&token), body).await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(
        done.json(),
        serde_json::json!({ "topic": "launch", "kept": 1, "withheld": 1, "labels": ["General"] })
    );
    let ops = fresh_state(port, &token, "/api/ops").await;
    let topic = ops["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "launch")
        .cloned()
        .expect("the knowledge list has the topic");
    assert_eq!(topic["workiq"], serde_json::json!(["General"]));
    agent.shutdown().await;
}

/// The knowledge list's entry for `name` in the ops view.
async fn listed_topic(port: u16, token: &str, name: &str) -> Value {
    let ops = fresh_state(port, token, "/api/ops").await;
    ops["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("the knowledge list has no {name}: {ops}"))
}

/// An import from Microsoft 365 keeps readable text (people as "Name <email>", no JSON
/// escapes or Markdown escapes), and says when it cut it: the topic ends with a line saying
/// where and about how much wasn't kept, the import's answer says so with what to do, and the
/// knowledge list marks the topic cut. Keeping 64,000 characters keeps it whole, asking for
/// 1 result keeps the most relevant one, and sizes out of bounds are refused in plain words
/// before anything is searched.
#[tokio::test]
async fn importing_from_microsoft_365_says_where_it_cut_and_keeps_more_or_fewer_when_asked() {
    let home = tempfile::tempdir().unwrap();
    let escaped = concat!(
        "**Organizer:** {\"emailAddress\":{\"name\":\"Ada Lovelace\",",
        "\"address\":\"ada@contoso.example\"}}\n",
        "**Location:** null\n",
        "\\u003CPerson\\u003EAda Lovelace\\u003C/Person\\u003E moved the launch \\[to May\\].",
    );
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", &"L".repeat(3_000), "allowed"),
            found_file("f2", "General", escaped, "allowed"),
        ],
    )
    .await;
    let read = |topic: &str| profile.knowledge().read(topic).unwrap();

    let cut = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "launch", "query": "the launch", "max_chars": 1000 }),
    )
    .await;
    assert_eq!(cut.status, 200, "{}", cut.body);
    let said = cut.json();
    assert_eq!(said["kept"], 1);
    assert_eq!(said.get("not_asked"), None);
    let note = said["cut"].as_str().expect("the answer says it was cut");
    assert!(
        note.starts_with(concat!(
            "Cut at 1,000 characters: the first result stops at \"[… cut here]\", ",
            "and 1 more result was left out. About ",
        )),
        "{note}"
    );
    assert!(
        note.ends_with(concat!(
            " more characters were not kept. Import again keeping more characters ",
            "(up to 64,000), or asking for fewer results.",
        )),
        "{note}"
    );
    let text = read("launch");
    let line = format!("[{}]", &note[..note.find(" Import again").unwrap()]);
    assert!(text.trim_end().ends_with(&line), "{text}");
    assert!(text.contains(&format!("{}\n[… cut here]", "L".repeat(1_000))));
    assert!(!text.contains(&"L".repeat(1_001)));
    assert_eq!(listed_topic(port, &token, "launch").await["cut"], true);

    let whole = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "launch", "query": "the launch", "replace": true, "max_chars": 64000 }),
    )
    .await;
    assert_eq!(whole.status, 200, "{}", whole.body);
    assert_eq!(
        whole.json(),
        json!({ "topic": "launch", "kept": 2, "withheld": 0, "labels": ["General"] })
    );
    let text = read("launch");
    assert!(text.contains(&"L".repeat(3_000)));
    assert!(
        !text.contains("[Cut at") && !text.contains("cut here]"),
        "{text}"
    );
    assert!(
        text.contains(concat!(
            "**Organizer:** Ada Lovelace <ada@contoso.example>\n",
            "Ada Lovelace moved the launch [to May].",
        )),
        "{text}"
    );
    for raw in ["\\u003C", "<Person>", "emailAddress", "\\[", "Location"] {
        assert!(!text.contains(raw), "{raw}: {text}");
    }
    assert_eq!(listed_topic(port, &token, "launch").await.get("cut"), None);

    let first = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "first", "query": "the launch", "max_results": 1 }),
    )
    .await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(
        first.json(),
        json!({
            "topic": "first", "kept": 1, "withheld": 0, "labels": ["General"], "not_asked": 1,
        })
    );
    assert!(
        !read("first").contains("Ada"),
        "the less relevant result is left out"
    );

    for (keep, says) in [
        (
            json!({ "max_chars": 500 }),
            "keep from 1,000 to 64,000 characters (16,000 by default), not 500",
        ),
        (
            json!({ "max_chars": 64001 }),
            "keep from 1,000 to 64,000 characters (16,000 by default), not 64,001",
        ),
        (
            json!({ "max_results": 0 }),
            "ask for at least 1 result, or leave the number of results empty for all",
        ),
    ] {
        let mut body = json!({ "topic": "refused", "query": "the launch" });
        body.as_object_mut()
            .unwrap()
            .extend(keep.as_object().unwrap().clone());
        let refused = import_workiq(port, Some(&token), body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], says);
    }
    assert!(profile.knowledge().read("refused").is_err());
    agent.shutdown().await;
}

/// The Knowledge panel's New topic dialog and its list's filter (#4329), on the page's own
/// scripts and a fake agent (tests/kb_new.test.cjs `part`, run in node).
fn kb_new_cases(part: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_new.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(part)
        .output()
        .expect("node must be installed to run the New topic tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// New topic saves what is written, a file or a link, says the size the topic keeps and when
/// it is over what context= takes, previews its text as safe Markdown, and gives it the
/// sharing chosen: Own peers unless another is, Private when marked personal.
#[test]
fn new_topic_saves_text_a_file_or_a_link_with_its_size_and_sharing() {
    kb_new_cases("topic");
}

/// New topic's source is one switch of native radios (#4594), no two of its controls sharing
/// their words. A file is chosen with Choose a file or dropped on its area, shows its name and
/// size, and Remove takes it back; one dropped beside the area, or while the topic saves, isn't
/// taken, nor opened by the browser.
#[test]
fn new_topic_chooses_its_source_in_one_switch_and_a_file_in_a_drop_area() {
    kb_new_cases("source");
}

/// New topic checks a field as it is left and all of them on Save (#4594): a problem takes the
/// hint's place until it is fixed, without its label again, and more than one are counted in the
/// footer with a link to each. A field left empty waits for Save, one left by a press of the
/// mouse for the click, and nothing is checked on the way to Cancel.
#[test]
fn new_topic_checks_a_field_as_it_is_left_and_links_each_problem() {
    kb_new_cases("messages");
}

/// Once New topic saved a topic (#4594), Open topic opens it, New topic starts an empty form and
/// Close goes back to Knowledge, which lists it; not while its sharing is still to save.
#[test]
fn new_topic_opens_what_it_saved_starts_another_or_closes() {
    kb_new_cases("saved");
}

/// New topic asks, on Cancel, before it replaces a topic, which keeps its sharing; shows a
/// refusal beside its field, keeping what was typed, even closed while it saves; and says when
/// the topic was saved but its sharing wasn't, saving only the sharing again.
#[test]
fn new_topic_asks_before_replacing_and_shows_each_refusal_by_its_field() {
    kb_new_cases("refusals");
}

/// The Knowledge list's filter asks the agent once the owner pauses, keeps its words while the
/// list refreshes, drops an answer that comes after a newer search, says when nothing matches,
/// and shows every topic, saying why, when it fails.
#[test]
fn the_knowledge_filter_keeps_its_words_and_drops_late_answers() {
    kb_new_cases("filter");
}

/// Edit in a knowledge topic's dialog (#4329), on the page's own scripts and a fake agent
/// (tests/kb_edit.test.cjs `part`, run in node).
fn kb_edit_cases(part: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_edit.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(part)
        .output()
        .expect("node must be installed to run the Edit topic tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Edit opens the topic's text in New topic's editor, with its preview, size and long note,
/// asks before it discards a change, keeps what was typed when a save fails, sends the version
/// it read, and shows the topic again as saved, the focus back on Edit.
#[test]
fn edit_topic_saves_the_text_with_the_version_it_read_and_keeps_it_when_a_save_fails() {
    kb_edit_cases("text");
}

/// A topic that changed since it was opened isn't overwritten: the refusal shows with Reload
/// topic, which asks, on Cancel, before what was typed is lost, and keeps it when it fails.
#[test]
fn a_topic_changed_since_edit_opened_offers_a_reload_that_asks_before_losing_the_text() {
    kb_edit_cases("stale");
}

/// Edit shows a Microsoft 365 topic's origin and labels as inert text, read-only, and sends
/// its mark back unchanged.
#[test]
fn editing_a_microsoft_365_topic_shows_its_labels_read_only_and_keeps_its_mark() {
    kb_edit_cases("m365");
}

/// Edit shows a troubleshooting guide's fields, its fix and verify picked from the agent's
/// checks, writes them in its front matter, keeping its other lines, and shows a refused guide
/// beside the field it names.
#[test]
fn editing_a_guide_writes_its_fields_in_the_front_matter_and_shows_a_refusal_by_its_field() {
    kb_edit_cases("guide");
}

/// Planning lessons and the owner's decisions keep their own editors in place of Edit and say
/// so; a stand-in source's topic and ops-summary say what replaces an edit.
#[test]
fn a_topic_another_feature_writes_keeps_its_own_editor_or_says_what_replaces_an_edit() {
    kb_edit_cases("writers");
}

/// The Import from Microsoft 365 dialog (tests/kb_import.test.cjs, on the page's own scripts
/// against a web UI whose Work IQ finds a long result and a short one): it refuses sizes out
/// of bounds inline, on the field; keeping 1,000 characters says where it cut, and the
/// knowledge list shows "cut" next to the size (and says it to a screen reader); 64,000
/// keeps all, unmarked; asking for 1 result says the rest were left out; closed while it
/// runs, the toast says it all.
#[tokio::test]
async fn the_import_dialog_keeps_more_or_fewer_results_and_the_list_says_cut() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", &"L".repeat(3_000), "allowed"),
            found_file("f2", "General", "Second result.", "allowed"),
        ],
    )
    .await;
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_import.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the import dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    assert_eq!(
        profile.knowledge().names(),
        ["cut-one", "first", "toasted", "whole"]
    );
    agent.shutdown().await;
}

/// The stand-in topics in `answer` (`standin`, from GET or DELETE /api/kb/{topic}), by name,
/// each with whether it then only takes messages.
fn standin_users(answer: &Value) -> Vec<(String, bool)> {
    let mut users: Vec<(String, bool)> = answer["standin"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap().to_owned();
            (name, t["takes_messages"].as_bool().unwrap())
        })
        .collect();
    users.sort();
    users
}

/// `DELETE /api/kb/{topic}`, only with the access token, deletes a knowledge base topic as
/// `proofkin kb remove` does, and answers the stand-in topics that answered from it, saying
/// which of them then only take messages (no other knowledge and no MCP tools left); `GET
/// /api/kb/{topic}` says the same beforehand, with the topic's size. A topic that is gone is
/// refused with 404 in plain words, an invalid name with 400; plan-lessons is deleted like
/// any other topic. The stand-in topics themselves stay as they were.
#[tokio::test]
async fn deleting_a_knowledge_topic_needs_the_token_and_names_the_stand_in_topics_using_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topics = [
        (
            "pay",
            json!({ "about": "Pay", "knowledge": ["payments-release"] }),
        ),
        (
            "start",
            json!({ "about": "Start", "knowledge": ["onboarding", "payments-release"] }),
        ),
        (
            "issues",
            json!({
                "about": "Issues",
                "knowledge": ["payments-release"],
                "mcp": { "tickets": ["get_ticket"] }
            }),
        ),
        (
            "join",
            json!({ "about": "Join", "knowledge": ["onboarding"] }),
        ),
    ];
    for (name, body) in topics {
        let path = format!("/api/standin/topics/{name}");
        standin_call(port, &token, "PUT", &path, body, 200).await;
    }
    let standin = std::fs::read(profile.standin_path()).unwrap();
    let kb = profile.knowledge();
    let path = "/api/kb/payments-release";

    let anonymous = call_ui(port, None, "DELETE", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert!(kb.read("payments-release").is_ok(), "it stays");

    let users = vec![
        ("issues".to_owned(), false),
        ("pay".to_owned(), true),
        ("start".to_owned(), false),
    ];
    let shown = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    let release = "The payments release ships on Friday.\n";
    assert_eq!(shown["chars"], release.chars().count(), "{shown}");
    assert_eq!(standin_users(&shown), users);
    assert!(shown.get("standin_error").is_none(), "{shown}");

    let removed = standin_call(port, &token, "DELETE", path, Value::Null, 200).await;
    assert_eq!(removed["removed"], "payments-release", "{removed}");
    assert_eq!(standin_users(&removed), users);
    assert_eq!(kb.names(), ["onboarding"]);
    standin_call(port, &token, "GET", path, Value::Null, 404).await;
    let ops = fresh_state(port, &token, "/api/ops").await;
    assert_eq!(ops["knowledge"].as_array().unwrap().len(), 1, "{ops}");
    assert_eq!(ops["knowledge"][0]["name"], "onboarding");

    // Gone already: refused in plain words, as an invalid name is.
    let missing = standin_call(port, &token, "DELETE", path, Value::Null, 404).await;
    assert_eq!(
        missing["error"],
        "There is no topic 'payments-release' any more."
    );
    let invalid = "/api/kb/Bad%20Name";
    let invalid = standin_call(port, &token, "DELETE", invalid, Value::Null, 400).await;
    let why = format!("{:#}", kb.remove("Bad Name").unwrap_err());
    assert_eq!(invalid["error"], why.as_str());
    assert_eq!(kb.names(), ["onboarding"]);

    // Now start has nothing else either; join never had.
    let onboarding = "/api/kb/onboarding";
    let shown = standin_call(port, &token, "GET", onboarding, Value::Null, 200).await;
    let users = vec![("join".to_owned(), true), ("start".to_owned(), true)];
    assert_eq!(standin_users(&shown), users);

    // plan-lessons goes like any other topic, lessons and all.
    kb.write(
        proofkin::retro::TOPIC,
        "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
        "",
    )
    .unwrap();
    let lessons = format!("/api/kb/{}", proofkin::retro::TOPIC);
    let removed = standin_call(port, &token, "DELETE", &lessons, Value::Null, 200).await;
    assert_eq!(removed["removed"], proofkin::retro::TOPIC);
    assert!(standin_users(&removed).is_empty(), "{removed}");
    assert_eq!(kb.names(), ["onboarding"]);
    assert_eq!(
        std::fs::read(profile.standin_path()).unwrap(),
        standin,
        "the stand-in topics stay as they were"
    );
    agent.shutdown().await;
}

/// A knowledge topic's dialog has Delete topic (tests/kb_topic.test.cjs, on the page's own
/// scripts against alice's web UI): its confirmation names the topic, its size and the
/// stand-in topics answering from it, saying which then only take messages; Cancel deletes
/// nothing; deleting closes the dialog and redraws the knowledge list without the topic,
/// focus on Import; a refusal shows inline in the server's words with the button back.
/// plan-lessons keeps Delete lesson for each lesson and gets Delete topic, which counts the
/// lessons left.
#[tokio::test]
async fn delete_topic_confirms_with_the_stand_in_topics_and_redraws_the_knowledge_list() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    profile
        .knowledge()
        .write(
            proofkin::retro::TOPIC,
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
                "- Check earlier. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
            ),
            "",
        )
        .unwrap();
    let topics = [
        (
            "pay",
            json!({ "about": "Pay", "knowledge": ["payments-release"] }),
        ),
        (
            "start",
            json!({ "about": "Start", "knowledge": ["onboarding", "payments-release"] }),
        ),
    ];
    for (name, body) in topics {
        let path = format!("/api/standin/topics/{name}");
        standin_call(port, &token, "PUT", &path, body, 200).await;
    }

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_topic.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the Delete topic tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    assert!(profile.knowledge().names().is_empty());
    agent.shutdown().await;
}

/// The Knowledge page shows each topic's sharing scope (#1551) and changes it, and only the
/// owner can (tests/kb_scope.test.cjs, on the page's own scripts against the owner's web UI):
/// each topic's and own skill's line shows its scope and why, and the page says once that topics
/// and skills from before scopes keep any and that Microsoft 365 labels still apply on top; a
/// topic's dialog shows who it goes to now and changes it (private, own, named peers or squads,
/// any) and its personal mark, which makes it private, saying "Saving…" and showing a refusal
/// inline in the agent's words; a change without the page's token, or with another, is refused
/// and changes nothing.
#[tokio::test]
async fn the_knowledge_page_shows_a_topics_scope_and_changes_it_and_only_the_owner_can_change_it() {
    use proofkin::knowledge::scope::{Scope, Why};
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let kb = profile.knowledge();
    // Written before topics had scopes: nothing records it.
    std::fs::create_dir_all(kb.dir()).unwrap();
    std::fs::write(kb.dir().join("architecture.md"), "Three services.\n").unwrap();
    kb.write("notes", "The API talks to Postgres.", "").unwrap();
    profile.skills().add("house-style", "Use tabs.").unwrap();

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_scope.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the Knowledge page's sharing tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    // What the page changed is the profile's; what it didn't touch keeps its default.
    let skill = profile.skills().sharing("house-style").unwrap().unwrap();
    assert_eq!((skill.scope, skill.why), (Scope::Own, Why::Chosen));
    let old = kb.sharing("architecture").unwrap();
    assert_eq!((old.scope, old.why), (Scope::Any, Why::Default));
    assert!(kb.read_if_exists("notes").unwrap().is_none());
    agent.shutdown().await;
}

#[tokio::test]
async fn the_open_skills_list_shows_a_skill_written_from_a_terminal_on_its_next_read() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skills_read.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .arg(profile.skills().dir())
        .output()
        .await
        .expect("node must be installed to run the Skills list test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    agent.shutdown().await;
}

/// Plugins & tools › Skills edits your own skills and customizes built-in ones (#2021;
/// tests/skill_edit.test.cjs, on the page's own scripts against the owner's web UI): Edit,
/// beside Remove and in the skill's dialog, fills the form with the skill's text to edit,
/// says "Editing name", keeps the name and focuses the instructions; Save changes replaces the
/// text and keeps the sharing scope; Cancel empties the form and leaves the skill unchanged;
/// removing the skill being edited empties the form too; Customize fills a built-in skill's
/// text under its name, saying first that saving makes your own copy, which replaces it for
/// this profile.
#[tokio::test]
async fn editing_a_skill_keeps_its_sharing_and_customize_copies_a_built_in_one() {
    use proofkin::knowledge::scope::{Scope, Why};
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    profile.skills().add("house-style", "Use tabs.").unwrap();

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skill_edit.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the skill editing tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    let skills = profile.skills();
    assert_eq!(skills.text("house-style").unwrap(), "Use spaces.");
    let sharing = skills.sharing("house-style").unwrap().unwrap();
    assert_eq!((sharing.scope, sharing.why), (Scope::Own, Why::Chosen));
    let own: Vec<_> = skills
        .list()
        .into_iter()
        .filter(|s| s.source == "profile")
        .map(|s| s.name)
        .collect();
    assert_eq!(own, ["code-review", "house-style"]);
    assert!(
        skills
            .text("code-review")
            .unwrap()
            .ends_with("\nAlso check the changelog.\n")
    );
    agent.shutdown().await;
}

/// A skill saved with front matter YAML can't read before saving refused it (#2033): its
/// description continued at column 0, as the owner's troubleshooting guide had it.
const UNREADABLE_SKILL: &str = "---\nname: plex\ndescription: Use it when runtime calls fail to \
                                get or\nset values\n---\nTroubleshoot.\n";

/// POST /api/skills and POST /api/agents refuse front matter YAML can't read, saying its key,
/// its line and what to do, and save nothing (#2033). Front matter YAML reads saves, a folded
/// description listed whole; a skill saved with front matter YAML can't read before stays
/// listed, with what can be read of its description and the error for its row.
#[tokio::test]
async fn saving_a_skill_or_an_agent_refuses_front_matter_yaml_cant_read_and_the_list_flags_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let host = format!("127.0.0.1:{port}");
    let said =
        "description, line 4: indent a continuation line, or put the description on one line";
    for path in ["/api/skills", "/api/agents"] {
        let body = json!({ "name": "", "text": UNREADABLE_SKILL }).to_string();
        let refused = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
        assert_eq!(refused.status, 400, "{path}: {}", refused.body);
        assert_eq!(refused.json()["error"], said, "{path}");
    }
    for path in ["/api/skills/plex", "/api/agents/plex"] {
        let got = request(port, "GET", path, &host, Some(&token), None).await;
        assert_eq!(got.status, 404, "{path} saved nothing: {}", got.body);
    }

    let folded = "---\nname: folded\ndescription: >\n  Use it when runtime calls\n  fail to get \
                  values\n---\nDo it.\n";
    for path in ["/api/skills", "/api/agents"] {
        let body = json!({ "name": "", "text": folded }).to_string();
        let saved = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
        assert_eq!(saved.status, 200, "{path}: {}", saved.body);
    }
    std::fs::write(profile.skills().dir().join("plex.md"), UNREADABLE_SKILL).unwrap();
    let listed = fresh_state(port, &token, "/api/skills").await;
    let row = |name: &str| {
        listed["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap_or_else(|| panic!("{name} isn't listed: {listed}"))
            .clone()
    };
    let plex = row("plex");
    assert_eq!(plex["front_matter_error"], said);
    assert_eq!(
        plex["description"],
        "Use it when runtime calls fail to get or set values"
    );
    let whole = "Use it when runtime calls fail to get values\n";
    assert_eq!(row("folded")["description"], whole);
    assert_eq!(row("folded").get("front_matter_error"), None);
    let agents = listed["agents"].as_array().unwrap();
    let folded_agent = agents.iter().find(|a| a["name"] == "folded").unwrap();
    assert_eq!(folded_agent["description"], whole);
    agent.shutdown().await;
}

/// Plugins & tools › Skills shows a long description whole and notes front matter YAML can't
/// read (#2033; tests/skill_edit.test.cjs descriptions, on the page's own scripts against the
/// owner's web UI): a 400-character description is all in its row, which wraps it and stops at
/// 3 lines, and in its tooltip; a skill saved with front matter YAML can't read says on its row
/// that its description can't be read in full, its tooltip says where and what to do, and it
/// keeps its Edit; the skill and agent forms show a save's refusal and keep what was typed.
#[tokio::test]
async fn the_skills_list_shows_a_long_description_whole_and_notes_front_matter_yaml_cant_read() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let skills = profile.skills();
    let long: String = "Use it when runtime calls fail to get or set values. "
        .repeat(8)
        .chars()
        .take(400)
        .collect();
    let (first, rest) = long.split_at(long[..200].rfind(' ').unwrap());
    let text = format!(
        "---\nname: long-one\ndescription: >-\n  {first}\n  {}\n---\nFollow the runbook.\n",
        rest.trim_start()
    );
    skills.add("long-one", &text).unwrap();
    std::fs::write(skills.dir().join("plex.md"), UNREADABLE_SKILL).unwrap();
    fresh_state(port, &token, "/api/skills").await;

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skill_edit.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .arg("descriptions")
        .output()
        .await
        .expect("node must be installed to run the skill list tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    let listed = skills.list();
    let long_one = listed.iter().find(|s| s.name == "long-one").unwrap();
    assert_eq!(long_one.description, long);
    assert!(
        skills.text("refused").is_err(),
        "the skill form saved nothing"
    );
    assert!(
        skills.agent("refused").is_err(),
        "the agent form saved nothing"
    );
    agent.shutdown().await;
}

/// Plugins & tools draws only the newest load of its lists (#3442; tests/skill_edit.test.cjs
/// order, on the page's own scripts against the owner's web UI): the load opening the dialog
/// starts is held until a newer load has drawn the lists and Cancel has focused a skill's Edit;
/// answering last, it draws nothing, so that Edit stays in the list with the focus, and the list
/// keeps the skill added in between.
#[tokio::test]
async fn an_older_load_of_plugins_and_tools_answering_last_draws_nothing_over_a_newer_one() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    profile.skills().add("house-style", "Use tabs.").unwrap();

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skill_edit.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .arg("order")
        .output()
        .await
        .expect("node must be installed to run the skill list tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    agent.shutdown().await;
}

/// Runs one part of the knowledge sharing cases (tests/knowledge_shares.test.cjs) in node, on
/// ui/index.html and ui/app.js's own functions.
fn knowledge_share_ui_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("knowledge_shares.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the knowledge sharing tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan step's approval to share a topic beyond its scope (#1551) names it by its name, scope,
/// size and hash, the peer, the step and why, never its text, and takes each answer: share it
/// once, share it and widen its scope for good to the peer or a squad of yours it is in, refuse
/// and run the step without it, or refuse and stop the step (asked first), saying so while it is
/// sent and showing a refusal inline in the agent's words.
#[test]
fn a_knowledge_approval_names_what_it_shares_never_its_text_and_takes_each_answer() {
    knowledge_share_ui_cases("approval");
}

/// On an agent that ran another person's task (#1551), what their agent shared waits under
/// Knowledge, each topic and skill by its name, size and hash: its owner keeps the topics they
/// check under the names they give (asked first before one of theirs is replaced) and the lesson
/// its memory held back, or keeps nothing; what is wrong shows inline, keeping what was checked
/// and typed while the section loads again.
#[test]
fn shared_knowledge_waits_under_knowledge_until_its_owner_keeps_it_or_not() {
    knowledge_share_ui_cases("received");
}

/// The web UI's audit log says each share of the owner's knowledge in words (#1551): the topic
/// or skill, its size and hash, the peer, the step and who approved it, never its text.
#[test]
fn the_audit_log_says_each_share_of_your_knowledge_in_words() {
    knowledge_share_ui_cases("audit");
}

/// The lesson in `answer`'s lessons with `text`.
fn lesson_said<'a>(answer: &'a Value, text: &str) -> &'a Value {
    let lessons = answer["lessons"].as_array().unwrap();
    let found = lessons.iter().find(|lesson| lesson["text"] == text);
    found.unwrap_or_else(|| panic!("no lesson {text}: {answer}"))
}

/// plan-lessons takes the owner's say through the web UI's API, only with the access token:
/// `PUT /api/kb/plan-lessons/{id}` marks a lesson Useful or Not useful or pins it, `POST
/// /api/kb/plan-lessons` adds one in the owner's words; each answers the lessons with their
/// counts and what the drafter does with each (`drafter`), as GET does. A bad body is refused
/// with 400 in plain words, a lesson that is gone with 404; other topics take no lessons.
#[tokio::test]
async fn plan_lessons_take_useful_not_useful_pins_and_new_lessons_only_with_the_token() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let kb = profile.knowledge();
    kb.write(
        proofkin::retro::TOPIC,
        concat!(
            "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) ",
            "<!-- lesson:id confirmed:2 contradicted:0 -->\n",
            "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) ",
            "<!-- lesson:id confirmed:0 contradicted:1 -->\n",
        ),
        "",
    )
    .unwrap();
    let topic = "/api/kb/plan-lessons";
    let shown = standin_call(port, &token, "GET", topic, Value::Null, 200).await;
    let small = lesson_said(&shown, "Keep checks small.");
    assert_eq!(
        (
            &small["confirmed"],
            &small["contradicted"],
            &small["drafter"]
        ),
        (&json!(2), &json!(0), &json!("reads")),
        "{shown}"
    );
    assert_eq!(small["run"], "r1");
    assert_eq!(
        (&small["by_owner"], &small["pinned"]),
        (&json!(false), &json!(false))
    );
    let big = lesson_said(&shown, "Use one big step.");
    assert_eq!(big["drafter"], "contradicted");
    assert!(big["feedback"].is_null());
    let small = format!("{topic}/{}", small["id"].as_str().unwrap());
    let big = format!("{topic}/{}", big["id"].as_str().unwrap());

    let before = kb.read(proofkin::retro::TOPIC).unwrap();
    let useful = json!({ "feedback": "useful" });
    let anonymous = call_ui(port, None, "PUT", &big, useful.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let mine = json!({ "text": "Give UI steps an hour." });
    let anonymous = call_ui(port, None, "POST", topic, mine.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert_eq!(kb.read(proofkin::retro::TOPIC).unwrap(), before);

    // Useful: the drafter reads it although later runs contradicted it.
    let changed = standin_call(port, &token, "PUT", &big, useful, 200).await;
    let said = lesson_said(&changed, "Use one big step.");
    assert_eq!(
        (&said["feedback"], &said["drafter"]),
        (&json!("useful"), &json!("reads"))
    );
    assert_eq!(said["contradicted"], 1);
    // Not useful: it isn't read; pinning takes that back, and it is read first.
    let not_useful = json!({ "feedback": "not_useful" });
    let changed = standin_call(port, &token, "PUT", &small, not_useful, 200).await;
    let said = lesson_said(&changed, "Keep checks small.");
    assert_eq!(
        (&said["feedback"], &said["drafter"]),
        (&json!("not_useful"), &json!("not_useful"))
    );
    let pin = json!({ "pinned": true });
    let changed = standin_call(port, &token, "PUT", &small, pin, 200).await;
    let said = lesson_said(&changed, "Keep checks small.");
    assert_eq!(
        (&said["pinned"], &said["drafter"]),
        (&json!(true), &json!("pinned"))
    );
    assert!(said["feedback"].is_null(), "{changed}");
    let none = json!({ "feedback": "none" });
    let changed = standin_call(port, &token, "PUT", &big, none, 200).await;
    assert_eq!(
        lesson_said(&changed, "Use one big step.")["drafter"],
        "contradicted"
    );

    let refused = [
        (
            json!({ "feedback": "great" }),
            "feedback is useful, not_useful or none.",
        ),
        (
            json!({ "feedback": "useful", "pinned": true }),
            "Give either feedback or pinned.",
        ),
        (json!({}), "Give either feedback or pinned."),
    ];
    for (body, why) in refused {
        let answer = standin_call(port, &token, "PUT", &big, body, 400).await;
        assert_eq!(answer["error"], why);
    }
    let unknown = json!({ "colour": "red" });
    let answer = standin_call(port, &token, "PUT", &big, unknown, 400).await;
    assert!(
        answer["error"].as_str().unwrap().contains("colour"),
        "{answer}"
    );
    let gone = format!("{topic}/0000000000000000");
    let answer = standin_call(port, &token, "PUT", &gone, json!({ "pinned": true }), 404).await;
    assert_eq!(answer["error"], "That lesson is no longer in plan-lessons.");

    // Add lesson: the owner's words, read by the drafter with the others.
    let added = standin_call(port, &token, "POST", topic, mine.clone(), 200).await;
    let said = lesson_said(&added, "Give UI steps an hour.");
    assert_eq!(said["id"], added["added"], "{added}");
    assert_eq!(
        (&said["by_owner"], &said["run"]),
        (&json!(true), &json!(""))
    );
    assert_eq!(
        (&said["confirmed"], &said["drafter"]),
        (&json!(0), &json!("reads"))
    );
    assert_eq!(added["lessons"].as_array().unwrap().len(), 3);
    let refused = [
        (mine, "That lesson is already in plan-lessons."),
        (
            json!({ "text": " \n " }),
            "Write the lesson in a few words first.",
        ),
        (
            json!({ "text": "x".repeat(301) }),
            "A lesson is one line of at most 300 characters.",
        ),
    ];
    for (body, why) in refused {
        let answer = standin_call(port, &token, "POST", topic, body, 400).await;
        assert_eq!(answer["error"], why);
    }
    let other = json!({ "text": "Any words." });
    let answer = standin_call(port, &token, "POST", "/api/kb/onboarding", other, 400).await;
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .starts_with("Only plan-lessons"),
        "{answer}"
    );
    let text = kb.read(proofkin::retro::TOPIC).unwrap();
    assert_eq!(proofkin::retro::lessons(&text).count(), 3, "{text}");
    assert!(
        text.contains("- Give UI steps an hour. (added by the owner, "),
        "{text}"
    );
    let shown = standin_call(port, &token, "GET", topic, Value::Null, 200).await;
    assert_eq!(shown["lessons"], added["lessons"]);
    agent.shutdown().await;
}

/// The owner's decisions on the Knowledge page (#1763): `GET /api/kb/owner-decisions` lists each
/// line with its id; only with the access token, `PUT /api/kb/owner-decisions/{id}` changes a
/// line's words in its place, said now on the Knowledge page with secrets redacted, and
/// `DELETE` removes it, the other lines staying as they were. Each is audited without the
/// decision's words. A bad body is refused with 400 in plain words, a decision that is gone
/// with 404, and the page's Delete of the whole topic with 400: nothing else writes it.
#[tokio::test]
async fn the_owner_edits_or_deletes_a_decision_on_the_knowledge_page_audited() {
    use proofkin::knowledge::decisions::{self, Decision};
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let kb = profile.knowledge();
    let tuesdays = Decision::new("Release on Tuesdays only.", "in a Develop session", 1_000);
    let heavy = Decision::new(
        "Run heavy steps on #devboxes.",
        "in a Develop session",
        2_000,
    );
    decisions::add(&kb, &tuesdays).unwrap();
    decisions::add(&kb, &heavy).unwrap();
    let listed = |decision: &Decision| {
        json!({
            "id": decision.id(),
            "text": decision.text,
            "date": decision.date,
            "said": decision.said,
        })
    };
    let topic = "/api/kb/owner-decisions";
    let shown = standin_call(port, &token, "GET", topic, Value::Null, 200).await;
    assert_eq!(
        shown["decisions"],
        json!([listed(&tuesdays), listed(&heavy)])
    );

    let path = format!("{topic}/{}", tuesdays.id());
    let before = kb.read(decisions::TOPIC).unwrap();
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let edit = json!({ "text": format!("Release on Wednesdays only, with token {secret}") });
    let anonymous = call_ui(port, None, "PUT", &path, edit.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let anonymous = call_ui(port, None, "DELETE", &path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let refused = [
        (
            json!({ "text": " \n " }),
            "Write the decision in a few words first.",
        ),
        (
            json!({ "text": "Release on\nWednesdays" }),
            "A decision is one line of at most 300 characters.",
        ),
        (
            json!({ "text": "x".repeat(301) }),
            "A decision is one line of at most 300 characters.",
        ),
    ];
    for (body, why) in refused {
        let answer = standin_call(port, &token, "PUT", &path, body, 400).await;
        assert_eq!(answer["error"], why);
    }
    let unknown = json!({ "text": "Release on Wednesdays.", "colour": "red" });
    let answer = standin_call(port, &token, "PUT", &path, unknown, 400).await;
    let why = answer["error"].as_str().unwrap();
    assert!(why.contains("colour"), "{answer}");
    let whole = standin_call(port, &token, "DELETE", topic, Value::Null, 400).await;
    let why = whole["error"].as_str().unwrap();
    assert!(why.contains("change one line at a time"), "{whole}");
    assert_eq!(kb.read(decisions::TOPIC).unwrap(), before);

    let changed = standin_call(port, &token, "PUT", &path, edit, 200).await;
    let now = &changed["decisions"];
    assert_eq!(now.as_array().unwrap().len(), 2, "{changed}");
    assert_eq!(
        now[0]["text"],
        "Release on Wednesdays only, with token [REDACTED:github-token]"
    );
    assert_eq!(now[0]["said"], "on the Knowledge page");
    assert_eq!(now[0]["id"], changed["changed"]);
    assert_eq!(now[1], listed(&heavy), "the other line stays as it was");
    let gone = standin_call(port, &token, "PUT", &path, json!({ "text": "Any." }), 404).await;
    assert_eq!(
        gone["error"],
        "That decision is no longer in owner-decisions."
    );

    let heavy_path = format!("{topic}/{}", heavy.id());
    let deleted = standin_call(port, &token, "DELETE", &heavy_path, Value::Null, 200).await;
    assert_eq!(deleted["removed"], heavy.id());
    assert_eq!(deleted["decisions"], json!([now[0]]));
    standin_call(port, &token, "DELETE", &heavy_path, Value::Null, 404).await;
    let text = kb.read(decisions::TOPIC).unwrap();
    assert!(
        !text.contains(&secret) && !text.contains("devboxes"),
        "{text}"
    );

    let audited: Vec<_> = AuditLog::read(&profile.audit_path(), 10)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.peer, entry.origin))
        .collect();
    let did = |what: &str| {
        let origin = format!(
            "Knowledge: boss {what} one of their decisions (owner-decisions) on the Knowledge page"
        );
        ("boss".to_owned(), Some(origin))
    };
    assert_eq!(audited, [did("changed"), did("deleted")]);
    let log = std::fs::read_to_string(profile.audit_path()).unwrap();
    for words in ["Tuesdays", "Wednesdays", "devboxes"] {
        assert!(!log.contains(words), "{log}");
    }
    agent.shutdown().await;
}

/// The plan-lessons dialog (tests/plan_lessons.test.cjs, on the page's own scripts against
/// alice's web UI): each lesson shows where it came from, its counts and whether the drafter
/// reads it, with Useful, Not useful and Pin as toggles named for the lesson that keep the
/// focus and say "Saving…" while they save; Add lesson has its label above, its hint below
/// and its errors inline in the server's words, keeping what was typed, and puts the new
/// lesson first; a lesson gone meanwhile is said inline; text meets WCAG AA in both themes.
#[tokio::test]
async fn plan_lessons_dialog_shows_counts_and_takes_feedback_pins_and_new_lessons() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    profile
        .knowledge()
        .write(
            proofkin::retro::TOPIC,
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) ",
                "<!-- lesson:id confirmed:2 contradicted:0 -->\n",
                "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) ",
                "<!-- lesson:id confirmed:0 contradicted:1 -->\n",
            ),
            "",
        )
        .unwrap();
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_lessons.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the plan-lessons dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    let text = profile.knowledge().read(proofkin::retro::TOPIC).unwrap();
    let rows: Vec<_> = proofkin::retro::lessons(&text).collect();
    assert_eq!(rows.len(), 2, "{text}");
    let mine = rows
        .iter()
        .find(|row| row.by_owner)
        .expect("the owner's lesson");
    assert_eq!((mine.text, mine.pinned), ("Give UI steps an hour.", true));
    let small = rows
        .iter()
        .find(|row| row.text == "Keep checks small.")
        .unwrap();
    assert!(small.pinned && small.feedback.is_none(), "{text}");
    agent.shutdown().await;
}

/// The owner's decisions on the Knowledge page (tests/owner_decisions.test.cjs, on the page's
/// own scripts against the boss's web UI, #1763): owner-decisions lists each decision with when
/// and where it was said, its words set as text, never markup, and has no Delete topic; its
/// Sharing says the decisions start private and marked personal, not that the owner marked them.
/// Edit decision puts its words in a field in their place, its label above and its hint below,
/// refuses an empty one inline and shows the agent's refusal in its words keeping what was
/// typed, then saves it in its place, said now on the Knowledge page; Delete decision asks
/// first. A decision gone meanwhile is said inline, and once the last one is deleted the list
/// says how decisions are kept. Each change goes through the audited routes, the topic staying;
/// text meets WCAG AA in both themes.
#[tokio::test]
async fn the_knowledge_page_shows_the_owners_decisions_and_edits_or_deletes_them() {
    use proofkin::knowledge::decisions::{self, Decision};
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let kb = profile.knowledge();
    // 2026-12-01 09:00:00 UTC, in seconds since the Unix epoch.
    let nine = 1_796_115_600;
    for (text, said, at) in [
        ("Release on Tuesdays only.", "in a Develop session", nine),
        (
            "Run heavy steps on #devboxes.",
            "in a Develop session",
            nine + 60,
        ),
        (
            "Ship <b>only</b> after review & sign-off.",
            "on the Knowledge page",
            nine + 120,
        ),
    ] {
        decisions::add(&kb, &Decision::new(text, said, at)).unwrap();
    }
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/owner_decisions.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the owner's decisions tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    let text = kb.read(decisions::TOPIC).unwrap();
    assert!(decisions::decisions(&text).is_empty(), "{text}");
    let audited: Vec<_> = AuditLog::read(&profile.audit_path(), 10)
        .unwrap()
        .into_iter()
        .filter_map(|entry| entry.origin)
        .collect();
    let did = |what: &str| {
        format!(
            "Knowledge: boss {what} one of their decisions (owner-decisions) on the Knowledge page"
        )
    };
    assert_eq!(
        audited,
        ["changed", "deleted", "deleted", "deleted"].map(did)
    );
    agent.shutdown().await;
}
