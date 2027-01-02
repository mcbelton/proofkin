// The tests of the stand-in's card and dialog, its tabs and its collections, and what the
// stand-in's other tests (`standin_*.rs`) share.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The ids of why the stand-in in `state` would not be active now.
fn inactive_ids(state: &Value) -> Vec<&str> {
    state["inactive"]
        .as_array()
        .unwrap()
        .iter()
        .map(|why| why["id"].as_str().unwrap())
        .collect()
}

/// Every file and folder under `dir`, each file with what it holds, but the web UI's sessions.
fn profile_files(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .is_some_and(|name| name == "ui-sessions.json")
            {
                continue;
            }
            if path.is_dir() {
                folders.push(path.clone());
                found.insert(path, None);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, Some(bytes));
            }
        }
    }
    found
}

/// The Stand-in dialog's General tab (tests/standin.test.cjs `general-name`) shows your name,
/// empty with the Work IQ display name it falls back to in its place, and your away message,
/// optional, with a count of its characters and a note on what `{name}` and `{until}` become
/// and the default line it replaces. A name or a message the server refuses shows next to its
/// own field (the server's `name` is your name's there, not a topic's), keeping what was typed
/// and saving nothing; both save together, the label and the note then naming you by it, and
/// clearing them goes back to the defaults. The profile keeps its name.
#[tokio::test]
async fn the_standin_general_tab_sets_your_name_and_away_message_noting_the_line_it_replaces() {
    let home = tempfile::tempdir().unwrap();
    let (_profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;

    standin_page("general-name", port, &token).await;

    let saved = Profile::open_in(home.path(), "alice").unwrap();
    assert_eq!(saved.config.display_name, None);
    assert_eq!(saved.name, "alice");
    agent.shutdown().await;
}

/// Stand-in › Topics adds a topic for a new subject with no knowledge ticked and no sources,
/// without leaving the dialog (tests/standin.test.cjs
/// `a-topic-is-added-with-no-knowledge-then-given-sources`): its card says it only takes
/// messages until it has knowledge or sources; Change on it adds a file under Its sources, and
/// its card then no longer says so, nor after saving it again, which keeps the source.
#[tokio::test]
async fn the_standin_topics_tab_adds_a_topic_with_no_knowledge_then_gives_it_sources() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;

    standin_page(
        "a-topic-is-added-with-no-knowledge-then-given-sources",
        port,
        &token,
    )
    .await;

    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(saved.topics.len(), 1);
    let topic = &saved.topics[0];
    assert_eq!(topic.name, "launch-plan");
    assert_eq!(topic.sources.len(), 1);
    assert!(!topic.has_nothing_to_answer_from());
    agent.shutdown().await;
}

/// Stand-in › Topics, when no knowledge base topic fits a topic (none ticked, or none in the
/// knowledge base), offers Import from Microsoft 365 in its knowledge field with the topic's
/// name filled in, and the way to give it sources (tests/standin.test.cjs
/// `the-knowledge-field-offers-an-import-named-for-the-topic-when-none-fits`); once the import
/// made a topic, the form offers it, ticked, saving nothing yet.
#[tokio::test]
async fn the_standin_topics_tab_offers_an_import_named_for_the_topic_when_no_knowledge_fits() {
    let home = tempfile::tempdir().unwrap();
    let (_profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;

    standin_page(
        "the-knowledge-field-offers-an-import-named-for-the-topic-when-none-fits",
        port,
        &token,
    )
    .await;

    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(state["topics"], json!([]), "it saved nothing");
    agent.shutdown().await;
}

/// Stand-in › Topics shows a refusal of the knowledge picked next to the knowledge field, in
/// the web API's words, which name no command line option or command, keeping what was picked
/// (tests/standin.test.cjs `a-knowledge-refusal-shows-the-web-apis-words`).
#[tokio::test]
async fn the_standin_topics_tab_shows_a_knowledge_refusal_in_the_web_apis_words() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;

    standin_page("a-knowledge-refusal-shows-the-web-apis-words", port, &token).await;

    let saved = proofkin::standin::StandIn::load(&profile.standin_path()).unwrap();
    assert!(
        saved.topics.is_empty(),
        "it saved nothing: {:?}",
        saved.topics
    );
    agent.shutdown().await;
}

/// Stand-in › Topics keeps a topic with knowledge as it was (tests/standin.test.cjs
/// `a-topic-with-knowledge-keeps-its-card-and-change`): its card says nothing of taking
/// messages, Change ticks its knowledge and offers nothing in its place, and saving it
/// unchanged keeps it the same.
#[tokio::test]
async fn the_standin_topics_tab_keeps_a_topic_with_knowledge_as_it_was() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let before = StandIn::load(&profile.standin_path()).unwrap();

    standin_page(
        "a-topic-with-knowledge-keeps-its-card-and-change",
        port,
        &token,
    )
    .await;

    let after = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(after.topics, before.topics);
    agent.shutdown().await;
}

/// Runs the `section` of the Stand-in card's cases (tests/standin.test.cjs) on the page's own
/// scripts, against alice's web UI at `port` with its access `token`. tokio's process, so the
/// web UI, on this test's runtime, answers the page while node runs.
async fn standin_page(section: &str, port: u16, token: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(section)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(token)
        .output()
        .await
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{section}: {stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Saves alice's automatic replies as the agent last read them a minute ago: scheduled until
/// two days from now, and reading them failing since 30 seconds ago for want of a sign-in.
fn standin_away_read(profile: &Profile) {
    use proofkin::standin::away::{self, Failing, Failure, LastRead, Replies};

    let now = Utc::now().timestamp();
    let read = away::State {
        read: Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3600,
                end: now + 2 * 86_400,
            },
        }),
        failing: Some(Failing {
            since: now - 30,
            why: Failure::SignIn,
        }),
    };
    read.save(&away::path(profile)).unwrap();
}

/// The web UI's Stand-in card shows whether the stand-in is on and would answer now, its away
/// mode, whether the owner counts as away and until when (with when the automatic replies
/// were last read and why reading them fails), when the agent last polled the Teams chats,
/// the warning while the stand-in is on and the owner away but the agent isn't running as a
/// sign-in service, the label and the topics, and turns it on and
/// off. Its dialog changes every setting the `proofkin standin` commands change: away mode,
/// the label (with a preview) and retention, with a stand-in agent picked that the factory no
/// longer has refused; topics, with the knowledge, skills and
/// MCP tools picked from what the profile offers (not Work IQ) and their mode, added, changed
/// and removed after a confirmation; never-answer subjects added and removed; the audience,
/// sensitivity labels, escalation and limits. Each refused change shows the endpoint's own
/// message next to the field it names, tied to it and focused, keeping what was typed, and
/// saves nothing; an unchanged form sends nothing; each button says it is busy while it saves.
#[tokio::test]
async fn the_standin_card_shows_the_state_and_changes_each_setting_naming_the_field_in_error() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_away_read(&profile);

    standin_page("card", port, &token).await;

    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(state["enabled"], true, "{state}");
    assert_eq!(state["away"]["setting"], "on");
    assert_eq!(state["label"]["set"], "Alice's helper");
    assert_eq!(state["retention"]["days"], 45);
    assert_eq!(state["audience"]["everyone"], true);
    assert_eq!(state["audience"]["deny"], json!([]));
    assert_eq!(state["limits"]["per_asker_per_day"], 3);
    assert_eq!(state["limits"]["chat_cooldown_secs"], 900);
    let mut labels: Vec<&str> = state["labels"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label.as_str().unwrap())
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, ["Confidential", "General"]);
    assert_eq!(state["escalation"], Value::Null);
    let topics = &state["topics"];
    assert_eq!(topics.as_array().unwrap().len(), 1, "{topics}");
    assert_eq!(topics[0]["name"], "payments-release");
    assert_eq!(topics[0]["mode"], "answer");
    assert_eq!(topics[0]["knowledge"], json!(["payments-release"]));
    assert_eq!(topics[0]["skills"], json!([]));
    let tools = json!({ "tickets": ["get_ticket", "search_tickets"] });
    assert_eq!(topics[0]["mcp"], tools);
    let defaults = json!(proofkin::standin::DEFAULT_NEVER);
    assert_eq!(state["never"]["subjects"], defaults);
    assert_eq!(state["never"]["default"], false, "the list was changed");
    agent.shutdown().await;
}

/// The Stand-in card and its dialog follow the accessibility guidelines on each tab: every
/// control has a name, every text field and group is described by its error, lists are
/// lists and groups have legends, nothing hidden is tabbable, the keyboard order follows the
/// page, the tabs are one stop that the arrow keys, Home and End move between (wrapping),
/// Escape gives focus back to the button that opened the dialog, Try it's result is
/// announced, and text (errors and warnings too) meets WCAG AA contrast in the light and
/// dark themes. The reply Answer… opens in the reading pane does too, with its Context… open
/// (#2826): Escape hides it, focus
/// on Resume, and discarding it gives focus back to Answer….
#[tokio::test]
async fn the_standin_card_is_labelled_keyboard_usable_and_meets_text_contrast_in_both_themes() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_away_read(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);

    standin_page("accessibility", port, &token).await;
    agent.shutdown().await;
}

/// The Stand-in dialog's Drafts tab (tests/standin.test.cjs `draft-sources`, #3799) lists what
/// drafts may use: memory and the knowledge base on, each tool by its server and each skill off
/// until its switch is turned on. Nothing is sent before Save changes, which sends only what
/// changed; a server that doesn't list its tools takes their names; a search never hides a
/// skill that is on; and a refusal shows by its group in the server's words.
#[tokio::test]
async fn the_standin_drafts_tab_turns_each_source_on_or_off_and_saves_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_actions(&profile);

    standin_page("draft-sources", port, &token).await;
    agent.shutdown().await;
}

/// Gives alice's factory the stand-in agent `name`: drafted from the stand-in template with
/// its fixtures, its build evaluated (every run passed) and released, signed off by her where
/// the release waits for her. The stand-in can answer by it.
fn standin_released_agent(profile: &Profile, name: &str) {
    use proofkin::factory::blueprint::from_value;
    use proofkin::factory::release::{self, Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, templates};

    let store = FactoryStore::of(profile);
    let template = proofkin::standin::TEMPLATE;
    let mut blueprint = templates::get(template).unwrap();
    blueprint["name"] = json!(name);
    blueprint["approvers"] = json!([]);
    let draft = Draft {
        blueprint: blueprint.clone(),
        provenance: Provenance {
            source: "template".into(),
            template: Some(template.into()),
            at: "2026-11-24T09:00:00Z".into(),
            ..Provenance::default()
        },
        tries: 0,
    };
    store
        .create_draft(name, &draft, "alice", "drafted")
        .unwrap();
    templates::write_fixtures(template, &store.fixtures_dir(name)).unwrap();
    let bp = from_value(&blueprint).unwrap();
    let build = build::build(&bp, &profile.skills()).unwrap();
    store.save_build(&build).unwrap();
    let key = SecretKey::generate();
    let evaluation = factory_fixture::passed(&store, &bp, &build.hash, &key, 1);
    let asked = Asked {
        evaluation: evaluation.id,
        by: "alice".into(),
        ..Asked::default()
    };
    let mut made = release::request(&store, "alice", &key, name, &asked).unwrap();
    if made.state != ReleaseState::Released {
        let version = made.manifest.version.clone();
        let report = release::report_of(&store, name, &version).unwrap();
        let yes = release::own_answer("alice", &key, &made, &report, true, "ok").unwrap();
        made = release::answer(&store, name, &version, yes).unwrap();
    }
    assert_eq!(made.state, ReleaseState::Released);
    proofkin::standin::agent_release(profile, name).unwrap();
}

/// The Stand-in dialog's General tab (tests/standin.test.cjs `general` and `general-kept`)
/// picks the model and the stand-in agent: it opens without waiting for the lists, then the
/// Model picker offers the profile's default, named (standin-small), and the models Copilot
/// offers, and the Stand-in agent picker offers none and the factory's stand-in agent helper;
/// Save changes saves what is picked, and only what changed. A model and an agent the profile
/// already has that the lists don't offer stay shown and chosen, before and after the lists
/// come, and saving another setting keeps them. The dialog fits its tab: no fixed height.
/// The list needs the access token.
#[tokio::test]
async fn the_standin_dialog_picks_the_model_and_the_stand_in_agent_from_what_the_profile_offers() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let anonymous = call_ui(port, None, "GET", "/api/standin/choices", Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let default = json!({ "provider": "copilot", "default": "standin-small" });
    standin_call(port, &token, "PUT", "/api/models", default, 200).await;
    standin_released_agent(&profile, "helper");

    standin_page("general", port, &token).await;

    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(saved.model, None);
    assert_eq!(saved.agent.as_deref(), Some("helper"));
    StandIn::update(&profile.standin_path(), |standin| {
        standin.model = Some("retired-model".into());
        standin.agent = Some("old-helper".into());
        Ok(())
    })
    .unwrap();

    standin_page("general-kept", port, &token).await;

    let kept = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(kept.model.as_deref(), Some("retired-model"));
    assert_eq!(kept.agent.as_deref(), Some("old-helper"));
    assert_eq!(kept.retention(), 40);
    agent.shutdown().await;
}

/// Stand-in › Topics lists a topic's sources and adds, refreshes and removes them
/// (tests/standin.test.cjs `sources`): changing a topic lists each source with its kind, size,
/// labels, when it was read, when it is read again, what was cut and the knowledge that keeps
/// it, with its weekly refresh switch (a link's or a search's), Refresh and Remove; a new topic
/// has none yet. A file picked is added; a link that can't be fetched, a search refused and
/// a 21st source show the server's words where they belong, keeping nothing. A refresh that
/// fails keeps the last copy's size and when it was read, saying why; at 20 sources Add is
/// off, saying why. Everything is labelled, tied to its errors, and in keyboard order.
#[tokio::test]
async fn the_standin_topics_tab_lists_adds_refreshes_and_removes_a_topics_sources() {
    use proofkin::standin::StandIn;
    use proofkin::standin::sources::{Origin, Source};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let pay = "/api/standin/topics/payments-release";
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    // A link and a Microsoft 365 search, as a fetch and Work IQ would have added them: the
    // link's refresh is refused (it is a loopback address), and the search, labeled and cut,
    // is read again each week.
    let kb = profile.knowledge();
    kb.write("payments-release-source-1", "The release notes.", "")
        .unwrap();
    kb.write("payments-release-source-2", "Launch is in May.", "")
        .unwrap();
    let read_at = Utc::now().timestamp() - 3600;
    let source = |id: u32, origin: Origin, chars: usize| Source {
        id,
        origin,
        knowledge: format!("payments-release-source-{id}"),
        chars,
        labels: Vec::new(),
        read_at,
        cut: None,
        weekly: false,
        failed: None,
        other: serde_json::Map::new(),
    };
    let link = Origin::Link {
        url: "http://127.0.0.1:9/notes".into(),
    };
    let search = Origin::Search {
        query: "launch plan".into(),
        from: Some("email".into()),
    };
    StandIn::update(&profile.standin_path(), |standin| {
        let topic = &mut standin.topics[0];
        topic.sources.push(source(1, link, 18));
        topic.sources.push(Source {
            labels: vec!["General".into()],
            cut: Some("Cut at 17 characters: about 40 more were not kept.".into()),
            weekly: true,
            ..source(2, search, 17)
        });
        for id in [1, 2] {
            topic
                .knowledge
                .push(format!("payments-release-source-{id}"));
        }
        Ok(())
    })
    .unwrap();

    standin_page("sources", port, &token).await;

    let saved = StandIn::load(&profile.standin_path()).unwrap();
    let sources = &saved.topics[0].sources;
    assert_eq!(sources.len(), 20);
    assert!(sources.iter().all(|s| s.id != 2), "the search is removed");
    assert!(kb.read("payments-release-source-2").is_err());
    let (linked, notes) = (&sources[0], &sources[1]);
    assert_eq!(
        (linked.id, linked.read_at, linked.weekly),
        (1, read_at, false)
    );
    assert!(linked.failed.is_some(), "{linked:?}");
    assert_eq!(notes.id, 3);
    assert!(notes.failed.is_some(), "{notes:?}");
    let text = kb.read("payments-release-source-3").unwrap();
    assert!(
        text.contains("ships on 11 June"),
        "it keeps the last copy: {text}"
    );
    agent.shutdown().await;
}

/// The Topics tab's skill picker (tests/standin.test.cjs `skills`) shows first only the skills
/// for answering questions (knowledge and review skills), each with what it does; a search
/// over every skill's name and what it does finds the rest, and Show all skills shows them
/// all. Skills a topic has stay shown and chosen, and saving keeps them; a skill ticked from
/// the search is saved.
#[tokio::test]
async fn the_standin_topics_tab_offers_the_answering_skills_first_and_finds_the_rest_by_search() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({
        "about": "The payments release",
        "knowledge": ["payments-release"],
        "skills": ["release-notes", "code-review"],
    });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;

    standin_page("skills", port, &token).await;

    let saved = StandIn::load(&profile.standin_path()).unwrap();
    let skills: Vec<(&str, Vec<&str>)> = saved
        .topics
        .iter()
        .map(|t| {
            let mut skills: Vec<&str> = t.skills.iter().map(String::as_str).collect();
            skills.sort_unstable();
            (t.name.as_str(), skills)
        })
        .collect();
    assert_eq!(
        skills,
        [
            ("payments-release", vec!["code-review", "release-notes"]),
            ("onboarding", vec!["diagnose", "threat-modeling"]),
        ]
    );
    agent.shutdown().await;
}

/// Writes alice's stand-in log as the stand-in keeps it, at now: a1a1a1a1 answered an hour
/// ago from payments-release, with an https source and a `javascript:` one, its reply posted;
/// b2b2b2b2 a taken message from Megan Bowen two hours ago, for two reasons; d4d4d4d4 skipped
/// three hours ago; c3c3c3c3 a taken message from the peer bob two days ago; e5e5e5e5 a taken
/// message three days ago, marked done a day ago; and 0a0a0a0a, a taken message never marked
/// done, a hundred days ago: past the retention period and the queue's 90 days. Returns now.
fn standin_logged(profile: &Profile) -> u64 {
    use proofkin::standin::log::{Entry, Posting, Who};
    use proofkin::standin::{Decision, Source};

    const DAY: u64 = 86_400;
    let now = u64::try_from(Utc::now().timestamp()).unwrap();
    let who = |id: &str, name: &str| Who {
        id: id.into(),
        name: name.into(),
    };
    let took = "Alice's stand-in (AI): Alice is away. I've taken a message for her.";
    let taken = Entry {
        id: String::new(),
        at: now,
        asker: who("adele@contoso.com", "Adele Vance"),
        chat: "19:payments@thread.v2".into(),
        chat_name: None,
        question_id: None,
        team_id: None,
        root_id: None,
        question: String::new(),
        decision: Decision::TakeMessage,
        rule: 8,
        reason: "no topic answers it".into(),
        reasons: Vec::new(),
        topic: None,
        reply: Some(took.into()),
        away_line: None,
        sources: Vec::new(),
        model: None,
        model_use: None,
        posting: None,
        done: None,
        answers: Vec::new(),
        confidence: None,
        thresholds: None,
        draft: None,
        mark: None,
        writing: None,
        reaction: None,
        practice: None,
        off_subject: None,
        lacking: None,
        held_by: None,
        question_html: None,
        asked_owner: Vec::new(),
    };
    let entries = [
        Entry {
            id: "0a0a0a0a".into(),
            at: now - 100 * DAY,
            question: "Can we talk about the spring offsite?".into(),
            ..taken.clone()
        },
        Entry {
            id: "e5e5e5e5".into(),
            at: now - 3 * DAY,
            question: "Can you sign off the budget?".into(),
            done: Some(now - DAY),
            ..taken.clone()
        },
        Entry {
            id: "c3c3c3c3".into(),
            at: now - 2 * DAY,
            asker: who("bob", "bob"),
            chat: "bob".into(),
            question: "Who owns the billing service?".into(),
            ..taken.clone()
        },
        Entry {
            id: "d4d4d4d4".into(),
            at: now - 3 * 3600,
            question: "lunch today?".into(),
            decision: Decision::Skip,
            rule: 1,
            reason: "it isn't a question for Alice".into(),
            reply: None,
            ..taken.clone()
        },
        Entry {
            id: "b2b2b2b2".into(),
            at: now - 2 * 3600,
            asker: who("megan@contoso.com", "Megan Bowen"),
            chat: "19:design@thread.v2".into(),
            question_id: Some("1700000000002".into()),
            question: "Can you review my design doc by Friday?".into(),
            reasons: vec![
                "it asks Alice to do something".into(),
                "no topic answers it".into(),
            ],
            ..taken.clone()
        },
        Entry {
            id: "a1a1a1a1".into(),
            at: now - 3600,
            question: "When does the payments release ship?".into(),
            decision: Decision::Answer,
            reason: "the topic payments-release answers it".into(),
            topic: Some("payments-release".into()),
            reply: Some("Alice's stand-in (AI): The payments release ships on Friday.".into()),
            sources: vec![
                Source {
                    title: "Payments release plan".into(),
                    link: Some("https://wiki.contoso.com/payments".into()),
                    section: Some("Dates".into()),
                },
                Source {
                    title: "Runbook".into(),
                    link: Some("javascript:alert(1)".into()),
                    section: None,
                },
            ],
            model: Some("copilot/gpt-5".into()),
            posting: Some(Posting::Posted {
                at: now - 3590,
                id: "msg-1".into(),
            }),
            ..taken
        },
    ];
    let path = profile.standin_log_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: String = entries
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();
    now
}

/// Writes alice's stand-in log with two reactions the stand-in suggested for questions that
/// mention her: f6f6f6f6, 🎉 to Megan Bowen's congratulations in Design review two hours ago,
/// its message taken; and a7a7a7a7, ✅ to Adele Vance's question an hour ago, which it
/// answered, not added as Work IQ refused it.
fn standin_suggested(profile: &Profile) {
    use proofkin::standin::Decision;
    use proofkin::standin::log::{Entry, Who};
    use proofkin::standin::reactions::{Emoji, Reacted, Reaction};

    let now = u64::try_from(Utc::now().timestamp()).unwrap();
    let congratulated = Entry {
        id: "f6f6f6f6".into(),
        at: now - 2 * 3600,
        asker: Who {
            id: "megan@contoso.com".into(),
            name: "Megan Bowen".into(),
        },
        chat: "19:design@thread.v2".into(),
        chat_name: None,
        question_id: Some("1700000000006".into()),
        team_id: None,
        root_id: None,
        question: "Alice, congrats on the launch, well done!".into(),
        decision: Decision::TakeMessage,
        rule: 8,
        reason: "no topic answers it".into(),
        reasons: Vec::new(),
        topic: None,
        reply: Some("Alice's stand-in (AI): Alice is away. I've taken a message for her.".into()),
        away_line: None,
        sources: Vec::new(),
        model: None,
        model_use: None,
        posting: None,
        done: None,
        answers: Vec::new(),
        confidence: None,
        thresholds: None,
        draft: None,
        mark: None,
        writing: None,
        reaction: Some(Reaction {
            emoji: Emoji::PartyPopper,
            why: "the message congratulates you or shares good news".into(),
            reacted: Reacted::Suggested,
            dismissed: None,
        }),
        practice: None,
        off_subject: None,
        lacking: None,
        held_by: None,
        question_html: None,
        asked_owner: Vec::new(),
    };
    let answered = Entry {
        id: "a7a7a7a7".into(),
        at: now - 3600,
        asker: Who {
            id: "adele@contoso.com".into(),
            name: "Adele Vance".into(),
        },
        question_id: Some("1700000000007".into()),
        question: "Alice, when does the payments release ship?".into(),
        decision: Decision::Answer,
        reason: "the topic payments-release answers it".into(),
        topic: Some("payments-release".into()),
        reply: Some("Alice's stand-in (AI): The payments release ships on Friday.".into()),
        reaction: Some(Reaction {
            emoji: Emoji::CheckMark,
            why: "the stand-in answered it".into(),
            reacted: Reacted::NotAdded {
                why: "Work IQ refused it (a policy denies the call), so the stand-in only \
                      suggests reactions until you set a place to react again"
                    .into(),
            },
            dismissed: None,
        }),
        ..congratulated.clone()
    };
    let path = profile.standin_log_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: String = [congratulated, answered]
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();
}

/// Stand-in › Topics and each place set the tone the model writes replies in, with a style
/// note, and each place what the stand-in does with the reaction it picks for a question that
/// mentions Alice (tests/standin.test.cjs `writing`). Waiting for you lists each reaction
/// suggested, with what it means and why it fits, or why it wasn't added, and Dismiss takes it
/// off, the log keeping it. Topics offers the default and the three tones, refuses a style
/// note over 300 characters next to it in the server's words, and saves a topic's tone and
/// note, listed on its card. A listed chat's tone, note and reactions save with Where it
/// listens, and a note of two lines is refused next to it. Try it shows the reply the model
/// wrote as it would post, the label first, its key term in bold, in the tone of the topic
/// anywhere not listed and of the chat there, and the writing step never got the question.
#[tokio::test]
async fn the_standin_sets_tones_and_reactions_and_shows_suggestions_and_written_replies() {
    use proofkin::standin::{Reactions, Tone};

    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(StandinModel {
        writes: true,
        ..StandinModel::default()
    });
    let (profile, agent, port, token) = standin_ui(home.path(), model.clone()).await;
    standin_two_topics(port, &token).await;
    let design = json!({ "chats": [{
        "id": "19:design@thread.v2", "name": "Design review", "kind": "group",
    }]});
    standin_call(port, &token, "PUT", "/api/standin/listening", design, 200).await;
    standin_suggested(&profile);

    standin_page("writing", port, &token).await;

    let standin = proofkin::standin::StandIn::load(&profile.standin_path()).unwrap();
    let topic = standin
        .topics
        .iter()
        .find(|t| t.name == "payments-release")
        .unwrap();
    assert_eq!(
        (topic.tone, topic.style.as_deref()),
        (Some(Tone::Friendly), Some("Use dates, not weekdays"))
    );
    let chat = &standin.chats[0];
    assert_eq!(
        (chat.tone, chat.style.as_str(), chat.reactions),
        (
            Some(Tone::Brief),
            "Use first names",
            Some(Reactions::Suggest)
        )
    );
    let entries = proofkin::standin::log::entries(&profile, 0, u64::MAX, None).unwrap();
    assert_eq!(entries.len(), 2, "Try it keeps nothing");
    assert!(
        entries
            .iter()
            .all(|e| e.reaction.as_ref().is_some_and(|r| r.dismissed.is_some())),
        "dismissed, the suggestions stay in the log"
    );
    let written: Vec<String> = model
        .prompts
        .lock()
        .unwrap()
        .iter()
        .filter(|prompt| prompt.contains("You write the reply"))
        .cloned()
        .collect();
    assert_eq!(
        written.len(),
        3,
        "Try it through the API and on the page anywhere, then in Design review"
    );
    for prompt in written {
        assert!(
            !prompt.contains("When does the payments release ship"),
            "{prompt}"
        );
    }
    agent.shutdown().await;
}

/// Signs alice (as Alice Smith) in to Work IQ through the fake Work IQ CLI, which keeps the
/// actions it is asked to do (posting in Teams): see [`standin_actions`]. Returns the CLI's
/// folder and its state's, which must outlive the test.
fn standin_workiq_actions(profile: &Profile) -> (tempfile::TempDir, tempfile::TempDir) {
    standin_workiq_in_mode(profile, "actions")
}

/// Signs alice (as Alice Smith, alice@contoso.com) in to Work IQ through the fake Work IQ CLI
/// in its mode `mode`. Returns the CLI's folder and its state's, which must outlive the test.
fn standin_workiq_in_mode(profile: &Profile, mode: &str) -> (tempfile::TempDir, tempfile::TempDir) {
    use proofkin::profile::{WorkIqAccount, WorkIqConnection};

    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), mode);
    let mut signed_in = profile.clone();
    signed_in.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("alice@contoso.com".into()),
            program: Some(cli),
        },
        upn: "alice@contoso.com".into(),
        display_name: "Alice Smith".into(),
        tenant_id: "tenant".into(),
        added: 0,
    });
    signed_in.save().unwrap();
    (bin, cli_state)
}

/// The actions the fake Work IQ CLI of [`standin_workiq_actions`] was asked to do, oldest
/// first: each call's arguments.
fn standin_actions(cli_state: &std::path::Path) -> Vec<Value> {
    match std::fs::read_to_string(cli_state.join("actions.jsonl")) {
        Ok(text) => text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Gives alice's stand-in, through her web UI at `port` with its access `token`, the topics
/// payments-release and onboarding, each answering from the knowledge base topic of its name.
async fn standin_two_topics(port: u16, token: &str) {
    for (name, about) in [
        ("payments-release", "The payments release"),
        ("onboarding", "How new people join the team"),
    ] {
        let topic = json!({ "about": about, "knowledge": [name] });
        let path = format!("/api/standin/topics/{name}");
        standin_call(port, token, "PUT", &path, topic, 200).await;
    }
}

/// Writes alice's stand-in log as [`standin_logged`] does, then scores the answer a1a1a1a1:
/// routing 90% sure, with the runner-up topic onboarding 40% sure; the whole question
/// covered; 2 of its 3 claims in the excerpts; 2 sources, one her own knowledge; and no
/// history; with the thresholds that applied, post at the default 80 and draft at the topic's
/// 60, and her mark: right. It adds three questions whose answer the stand-in held as a draft
/// for her, scored the same: f6f6f6f6 and a8a8a8a8 from Megan Bowen in her Teams chat, as
/// b2b2b2b2 was asked, 100 and 80 minutes ago, and c7c7c7c7 from the peer bob a day ago.
fn standin_scored(profile: &Profile) {
    use proofkin::standin::Source;
    use proofkin::standin::confidence::{self, Applied, Confidence, History, SetBy, Sourced};
    use proofkin::standin::drafts::Draft;
    use proofkin::standin::log::{Entry, Mark};

    let now = standin_logged(profile);
    let path = profile.standin_log_path();
    let mut entries: Vec<Entry> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let sourced = Sourced {
        count: 2,
        own: 1,
        dated: 2,
        stale: 0,
        fresh_days: 180,
    };
    let score = Confidence::of(vec![
        confidence::routing(Some(90), Some(("onboarding", Some(40)))),
        confidence::coverage(false),
        confidence::grounding(2, 3),
        confidence::sources(&sourced),
        confidence::history(&History::default()),
    ]);
    let applied = Applied {
        post_at: 80,
        post_at_from: SetBy::Default,
        draft_at: 60,
        draft_at_from: SetBy::Topic,
    };
    let answered = entries.iter_mut().find(|e| e.id == "a1a1a1a1").unwrap();
    answered.confidence = Some(score.clone());
    answered.thresholds = Some(applied);
    answered.mark = Some(Mark::Right);
    let taken = entries.iter().find(|e| e.id == "b2b2b2b2").unwrap().clone();
    let peer = entries.iter().find(|e| e.id == "c3c3c3c3").unwrap().clone();
    let source = Source {
        title: "Payments release plan".into(),
        link: Some("https://wiki.contoso.com/payments".into()),
        section: Some("Dates".into()),
    };
    let held = |id: &str, from: &Entry, at: u64, question: &str, answer: &str| Entry {
        id: id.into(),
        at,
        question: question.into(),
        reasons: Vec::new(),
        reason: "the confidence score is below post-at 80 (the default) and at or above \
                 draft-at 60 (the topic's): the answer waits as a draft for you"
            .into(),
        confidence: Some(score.clone()),
        thresholds: Some(applied),
        draft: Some(Draft::of(
            "payments-release",
            answer.into(),
            vec![source.clone()],
            None,
        )),
        ..from.clone()
    };
    entries.extend([
        held(
            "f6f6f6f6",
            &taken,
            now - 100 * 60,
            "When does the payments release ship?",
            "The payments release ships on Friday.",
        ),
        held(
            "a8a8a8a8",
            &taken,
            now - 80 * 60,
            "Is the payments release on track?",
            "It is on track for Friday.",
        ),
        held(
            "c7c7c7c7",
            &peer,
            now - 86_400,
            "Who reviews the billing service?",
            "The billing team reviews it.",
        ),
    ]);
    let lines: String = entries
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();
}

/// The owner's log, the digest and Try it show each answer's confidence score
/// (tests/standin.test.cjs `confidence`): the log and the digest fold it under its score,
/// unfolding to how each signal counted in the server's words (routing with the runner-up
/// topic, coverage, grounding as the share of the answer's claims in its excerpts, sources and
/// history), and the log the thresholds that applied, each with whose it is; an unfolded
/// score stays so when the log shows again. The log shows a draft the stand-in held, the
/// digest that it waits, and both the owner's right mark. Try it shows the score, each signal
/// and the thresholds of a trial: the defaults, then the topic's, holding the answer as a
/// draft it shows, then a listed place's, higher. Its What's missing names the question's
/// subject, never the owner's name a question to her starts with.
#[tokio::test]
async fn the_standin_log_digest_and_try_it_show_each_answers_score_signals_and_thresholds() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_scored(&profile);
    let logged = std::fs::read_to_string(profile.standin_log_path()).unwrap();

    standin_page("confidence", port, &token).await;

    assert_eq!(
        std::fs::read_to_string(profile.standin_log_path()).unwrap(),
        logged,
        "Try it logs nothing"
    );
    agent.shutdown().await;
}

/// Settings › Stand-in's General tab turns the label that tells askers how sure the stand-in
/// is off and on (tests/standin.test.cjs `label`): on by default, ticked, saved alone when it
/// changes, and shown as saved when the dialog opens again; in the tab's keyboard order.
#[tokio::test]
async fn the_standin_general_tab_turns_the_confidence_label_off_and_on() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;

    standin_page("label", port, &token).await;

    let standin = proofkin::standin::StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(standin.confidence_label, Some(true), "turned on again");
    agent.shutdown().await;
}

/// Issue #3181: the stand-in's queue, digest and log update on their collection events, not on
/// a timer. Through app.js's own api(), the first read is whole; an event reads only the
/// collection it names, the versioned queue and log with ?since= the version the page has and
/// every one with If-None-Match, and merges the delta by id in the list's order (the log newest
/// first, the queue oldest first), keeping the endpoint's own fields and merging the queue's
/// reactions, which come as a delta of their own; the parts an event doesn't name aren't read
/// or drawn again; the digest, which is no list, is never sent since. An event the page is up
/// to date with, or of a collection it doesn't keep, reads nothing, and events during a read
/// make one more read, not one each. Every 5 minutes the health panel and the machine invites
/// are read only while their card shows, GitHub, Tracker and Remote access are asked, the parts
/// no collection event follows are read with If-None-Match, and a hidden tab reads nothing.
/// A notice of the page's state (#5173), with the parts it names or an older boss's without,
/// draws only what changed in it, Tasks by the ids that did
/// (tests/live_collections.test.cjs, run in node).
#[test]
fn the_stand_ins_collections_update_on_their_events_with_since_and_304s_not_on_a_timer() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/live_collections.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the web UI's live collection tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
