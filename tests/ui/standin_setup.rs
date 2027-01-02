// The tests of the stand-in's setup flow: its steps and suggestions, through the API and in its
// dialog.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// A fake MCP server over streamable HTTP for setting up answering in a place: it lists the tool
/// search_pages, which says it only reads, and edit_page, which says it changes things. Its URL.
async fn serve_docs_mcp() -> String {
    async fn answer(body: String) -> axum::response::Response {
        use axum::response::IntoResponse;
        let message: Value = serde_json::from_str(&body).unwrap();
        let id = message["id"].clone();
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "docs", "version": "1" },
            }),
            "tools/list" => json!({ "tools": [
                {
                    "name": "search_pages",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true },
                },
                {
                    "name": "edit_page",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false },
                },
            ]}),
            _ => return axum::http::StatusCode::ACCEPTED.into_response(),
        };
        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
    }
    let app = axum::Router::new().route("/mcp", axum::routing::post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    url
}

/// Setting up answering in a place (#1847) saves each step as the tab that sets it would. In
/// the group chat Design review: Subject makes the topic release-faq with no knowledge and no
/// sources, which only takes messages, and sets the place's brief and topic; Sources adds a
/// file to it as Its sources does, and starts learning from the place through Learn from this
/// place, whose refusal it gives in the same words, naming its field within `learn`; Skills and
/// read-only tools gives it a skill and a tool that only reads, refusing one its server says
/// changes things; Rules sets the mode, when, the off-subject setting, the escalation contact
/// and the topic's expert; Try it judges two questions in a batch as the Try it tab judges each
/// there; and Practice, then go live refuses going live while Teams replies are off, as Where
/// it listens does, and keeps the place in practice. The chat saved through the tabs with the
/// same settings is the same as the one set up in the flow, and saving the topic again in the
/// Topics tab changes nothing.
#[tokio::test]
async fn the_standin_setup_flow_saves_each_step_as_its_tab_would() {
    use proofkin::mcp::McpServer;
    use proofkin::standin::{Escalation, StandIn};

    const DESIGN: &str = "19:design@thread.v2";
    const REVIEW: &str = "19:review@thread.v2";

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let docs = serve_docs_mcp().await;
    profile
        .update_shares(|shares| shares.add_mcp("app", "docs", McpServer::remote(&docs, false)))
        .unwrap();
    let chats = json!({ "chats": [
        { "id": DESIGN, "name": "Design review", "kind": "group" },
        { "id": REVIEW, "name": "Release review", "kind": "group" },
    ]});
    standin_call(port, &token, "PUT", "/api/standin/listening", chats, 200).await;
    let place = json!({ "chat": DESIGN });
    let setup = |step: &str| format!("/api/standin/setup/{step}");
    let opened = json!({ "place": place });
    let flow = standin_call(port, &token, "POST", "/api/standin/setup", opened, 200).await;
    assert_eq!(flow["step"], "subject", "{flow}");
    assert_eq!(flow["name"], "the group chat \"Design review\"");
    assert_eq!(flow["topic"], Value::Null);

    let brief = "Designers ask when the payments release ships and what is in it.";
    let subject = json!({
        "place": place, "brief": brief, "topic": "release-faq",
        "about": "The payments release: its dates and scope",
    });
    let flow = standin_call(port, &token, "POST", &setup("subject"), subject, 200).await;
    assert_eq!(flow["step"], "sources", "{flow}");
    assert_eq!(flow["steps"][0]["state"], "saved");
    assert_eq!(flow["topic"]["name"], "release-faq");
    assert_eq!(flow["topic"]["knowledge"], json!([]));
    assert_eq!(flow["topic"]["sources"], 0);
    let only = "it has no knowledge or sources yet: until it has some, it only takes messages";
    assert_eq!(flow["topic"]["only_takes_messages"], only);
    assert_eq!(flow["brief"], brief);
    assert_eq!(flow["topics"], json!(["release-faq"]));

    let data = data_encoding::BASE64.encode(b"The payments release ships on Friday.");
    let file = json!({ "file": { "name": "release.md", "data": data } });
    let source = json!({ "place": place, "source": file, "next": false });
    let flow = standin_call(port, &token, "POST", &setup("sources"), source, 200).await;
    assert_eq!(flow["step"], "sources", "next: false stays at the step");
    assert_eq!(
        flow["sources"]["added"]["knowledge"], "release-faq-source-1",
        "{flow}"
    );
    assert_eq!(flow["topic"]["only_takes_messages"], Value::Null);
    let learn = json!({ "place": place, "learn": { "days": 5 } });
    let refused = standin_call(port, &token, "POST", &setup("sources"), learn, 400).await;
    let tab = json!({ "place": place, "days": 5 });
    let tab = standin_call(port, &token, "POST", "/api/standin/learn", tab, 400).await;
    assert_eq!(tab["field"], "days");
    assert_eq!(
        refused,
        json!({ "error": tab["error"], "field": "learn.days" })
    );
    let flow = standin_call(
        port,
        &token,
        "POST",
        &setup("sources"),
        opened_at(&place),
        200,
    )
    .await;
    assert_eq!(flow["step"], "skills");

    let changes = json!({ "place": place, "mcp": { "docs": ["edit_page"] } });
    let refused = standin_call(port, &token, "POST", &setup("skills"), changes, 400).await;
    let why = "'edit_page' of the MCP server 'docs' can change things: its server doesn't say \
               it only reads, and the stand-in uses only tools that only read";
    assert_eq!(refused, json!({ "error": why, "field": "mcp" }));
    let skills = json!({
        "place": place, "skills": ["release-notes"], "mcp": { "docs": ["search_pages"] },
    });
    let flow = standin_call(port, &token, "POST", &setup("skills"), skills, 200).await;
    assert_eq!(flow["step"], "rules", "{flow}");
    assert_eq!(flow["topic"]["skills"], json!(["release-notes"]));
    assert_eq!(flow["topic"]["mcp"], json!({ "docs": ["search_pages"] }));

    let rules = json!({
        "place": place, "mode": "any-question", "when": "always", "off_subject": "take-message",
        "escalation": { "name": "Megan Bowen" }, "expert": "Sam Lee",
    });
    let flow = standin_call(port, &token, "POST", &setup("rules"), rules, 200).await;
    assert_eq!(flow["step"], "try-it", "{flow}");
    let set = json!({
        "mode": "any-question", "when": "always", "off_subject": "take-message",
        "off_subject_now": "take-message", "expert": "Sam Lee",
        "escalation": { "name": "Megan Bowen", "teams_user": null, "shown": "Megan Bowen" },
    });
    assert_eq!(flow["rules"], set);

    let asker = "Adele Vance <adele@contoso.com>";
    let questions = [
        "When does the payments release ship?",
        "What's the compensation and pay policy?",
    ];
    let tried = json!({ "place": place, "asker": asker, "questions": questions });
    let flow = standin_call(port, &token, "POST", &setup("try-it"), tried, 200).await;
    assert_eq!(flow["step"], "go-live", "{flow}");
    assert_eq!(flow["tried"].as_array().unwrap().len(), 2);
    assert_eq!(flow["judged"]["take-message"], 2, "{flow}");
    for (index, question) in questions.iter().enumerate() {
        let asked = json!({ "asker": asker, "question": question, "place": place });
        let tab = standin_call(port, &token, "POST", "/api/standin/try", asked, 200).await;
        for key in [
            "question", "decision", "rule", "reason", "topic", "reply", "place",
        ] {
            assert_eq!(flow["tried"][index][key], tab[key], "{key}: {flow}");
        }
    }

    let live = json!({ "place": place, "status": "live" });
    let refused = standin_call(port, &token, "POST", &setup("go-live"), live, 400).await;
    let tab = json!({ "chats": [
        {
            "id": DESIGN, "name": "Design review", "kind": "group", "status": "live",
            "mode": "any-question", "when": "always", "off_subject": "take-message",
            "topics": ["release-faq"], "brief": brief,
        },
        { "id": REVIEW, "name": "Release review", "kind": "group" },
    ]});
    let tab = standin_call(port, &token, "PUT", "/api/standin/listening", tab, 400).await;
    assert_eq!(tab["field"], "chats[0].status");
    assert_eq!(refused, json!({ "error": tab["error"], "field": "status" }));
    let practice = json!({ "place": place, "status": "practice" });
    let flow = standin_call(port, &token, "POST", &setup("go-live"), practice, 200).await;
    assert_eq!(flow["finished"], true, "{flow}");
    assert_eq!(flow["status"], "practice");

    let flowed = StandIn::load(&profile.standin_path()).unwrap();
    let tabs = json!({ "chats": [
        {
            "id": DESIGN, "name": "Design review", "kind": "group",
            "mode": "any-question", "when": "always", "off_subject": "take-message",
            "topics": ["release-faq"], "brief": brief,
        },
        {
            "id": REVIEW, "name": "Release review", "kind": "group",
            "mode": "any-question", "when": "always", "off_subject": "take-message",
            "topics": ["release-faq"], "brief": brief,
        },
    ]});
    standin_call(port, &token, "PUT", "/api/standin/listening", tabs, 200).await;
    let topic = json!({
        "about": "The payments release: its dates and scope", "skills": ["release-notes"],
        "mcp": { "docs": ["search_pages"] }, "expert": "Sam Lee",
    });
    let path = "/api/standin/topics/release-faq";
    standin_call(port, &token, "PUT", path, topic, 200).await;
    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(
        saved.topics, flowed.topics,
        "the Topics tab saves it the same"
    );
    assert_eq!(
        saved.chats[0], flowed.chats[0],
        "the tab keeps the flow's progress"
    );
    let mut design = saved.chats[0].clone();
    assert!(design.setup.take().unwrap().finished);
    let review = saved.chats[1].clone();
    assert_eq!(review.setup, None);
    assert_eq!(
        (design.id.as_str(), design.name.as_str()),
        (DESIGN, "Design review")
    );
    let same = proofkin::standin::listening::ListenedChat {
        id: review.id.clone(),
        name: review.name.clone(),
        ..design
    };
    assert_eq!(
        same, review,
        "set up in the flow or in the tabs, the chat is the same"
    );
    let contact = Escalation {
        name: "Megan Bowen".into(),
        ..Escalation::default()
    };
    assert_eq!(saved.escalation, Some(contact));
    agent.shutdown().await;
}

/// A request to the flow with only its place: `{"place": place}`.
fn opened_at(place: &Value) -> Value {
    json!({ "place": place })
}

/// The flow in a place can be left at any step, and resumes there: Where it listens shows the
/// step each place's flow was left at, saving the places there keeps it, and opening it again
/// from the place resumes it at that step, with what the steps before saved. Each place has a
/// flow of its own, so another place's opens at Subject. A place the owner hasn't listed can't
/// be set up.
#[tokio::test]
async fn the_standin_setup_flow_left_at_a_step_resumes_there_when_its_place_opens_it() {
    use proofkin::standin::StandIn;
    use proofkin::standin::setup::Step;

    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const DESIGN: &str = "19:design@thread.v2";

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_two_topics(port, &token).await;
    let places = json!({
        "chats": [{ "id": DESIGN, "name": "Design review", "kind": "group" }],
        "teams": [{ "id": PAYMENTS, "name": "Payments" }],
    });
    let listening = "/api/standin/listening";
    let listed = standin_call(port, &token, "PUT", listening, places, 200).await;
    assert_eq!(listed["teams"][0]["setup"], Value::Null);
    let team = json!({ "team": PAYMENTS });
    let open = "/api/standin/setup";
    standin_call(port, &token, "POST", open, opened_at(&team), 200).await;
    let subject = json!({
        "place": team, "brief": "Release managers ask about dates.", "topic": "payments-release",
    });
    let path = "/api/standin/setup/subject";
    standin_call(port, &token, "POST", path, subject, 200).await;
    let path = "/api/standin/setup/sources";
    let stay = json!({ "place": team, "next": false });
    standin_call(port, &token, "POST", path, stay, 200).await;

    let left = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    let progress = &left["teams"][0]["setup"];
    assert_eq!(progress["step"], "sources", "{left}");
    assert_eq!(progress["finished"], false);
    assert_eq!(progress["topic"], "payments-release");
    let shown = "at Sources (Subject saved, Sources saved)";
    assert_eq!(progress["shown"], shown);
    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(saved.teams[0].setup.as_ref().unwrap().step, Step::Sources);

    let again = json!({
        "chats": [{ "id": DESIGN, "name": "Design review", "kind": "group" }],
        "teams": [{
            "id": PAYMENTS, "name": "Payments", "topics": ["payments-release"],
            "brief": "Release managers ask about dates and scope.",
        }],
    });
    let resaved = standin_call(port, &token, "PUT", listening, again, 200).await;
    assert_eq!(resaved["teams"][0]["setup"]["step"], "sources", "{resaved}");

    let resumed = standin_call(port, &token, "POST", open, opened_at(&team), 200).await;
    assert_eq!(resumed["step"], "sources", "{resumed}");
    assert_eq!(resumed["finished"], false);
    let states: Vec<(&str, &Value, &Value)> = resumed["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (
                step["id"].as_str().unwrap(),
                &step["state"],
                &step["current"],
            )
        })
        .collect();
    let (saved_state, null, yes, no) = (json!("saved"), Value::Null, json!(true), json!(false));
    assert_eq!(
        states,
        [
            ("subject", &saved_state, &no),
            ("sources", &saved_state, &yes),
            ("skills", &null, &no),
            ("rules", &null, &no),
            ("try-it", &null, &no),
            ("go-live", &null, &no),
        ]
    );
    assert_eq!(resumed["topic"]["name"], "payments-release");
    assert_eq!(
        resumed["brief"],
        "Release managers ask about dates and scope."
    );

    let chat = json!({ "chat": DESIGN });
    let other = standin_call(port, &token, "POST", open, opened_at(&chat), 200).await;
    assert_eq!(other["step"], "subject", "{other}");
    let lunch = json!({ "chat": "19:lunch@thread.v2" });
    let refused = standin_call(port, &token, "POST", open, opened_at(&lunch), 400).await;
    let why = "you haven't listed the chat 19:lunch@thread.v2 where it listens: add it and \
               save, then set it up";
    assert_eq!(refused, json!({ "error": why, "field": "place" }));
    agent.shutdown().await;
}

/// Skip skips a step of the flow, leaving what it sets as it is, and the flow goes on to the
/// next step: skipping Subject keeps the place's brief and topics, and the flow then works on
/// the place's own topic; skipping the others keeps the topic, the escalation contact and the
/// place's status; past the last step, the flow is finished. A step it doesn't have is
/// refused, naming the field.
#[tokio::test]
async fn the_standin_setup_flow_skips_a_step_leaving_what_it_sets_and_goes_on() {
    use proofkin::standin::StandIn;

    const DESIGN: &str = "19:design@thread.v2";

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_two_topics(port, &token).await;
    let places = json!({ "chats": [{
        "id": DESIGN, "name": "Design review", "kind": "group", "mode": "mentioned",
        "topics": ["onboarding"], "brief": "New joiners ask how things work.",
    }]});
    standin_call(port, &token, "PUT", "/api/standin/listening", places, 200).await;
    let place = json!({ "chat": DESIGN });
    standin_call(
        port,
        &token,
        "POST",
        "/api/standin/setup",
        opened_at(&place),
        200,
    )
    .await;
    let before = StandIn::load(&profile.standin_path()).unwrap();

    let skip = |step: &str| format!("/api/standin/setup/{step}/skip");
    let flow = standin_call(
        port,
        &token,
        "POST",
        &skip("subject"),
        opened_at(&place),
        200,
    )
    .await;
    assert_eq!(flow["step"], "sources", "{flow}");
    assert_eq!(flow["steps"][0]["state"], "skipped");
    assert_eq!(flow["topic"]["name"], "onboarding", "the place's own topic");
    for (step, next) in [
        ("sources", "skills"),
        ("skills", "rules"),
        ("rules", "try-it"),
        ("try-it", "go-live"),
    ] {
        let flow = standin_call(port, &token, "POST", &skip(step), opened_at(&place), 200).await;
        assert_eq!(flow["step"], next, "{flow}");
        assert_eq!(flow["finished"], false);
    }
    let flow = standin_call(
        port,
        &token,
        "POST",
        &skip("go-live"),
        opened_at(&place),
        200,
    )
    .await;
    assert_eq!(flow["finished"], true, "{flow}");
    let skipped: Vec<&Value> = flow["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| &step["state"])
        .collect();
    assert!(skipped.iter().all(|state| **state == "skipped"), "{flow}");

    let after = StandIn::load(&profile.standin_path()).unwrap();
    let mut chat = after.chats[0].clone();
    chat.setup = before.chats[0].setup.clone();
    assert_eq!(chat, before.chats[0], "skipping changed the place");
    assert_eq!(after.topics, before.topics);
    assert_eq!(after.escalation, before.escalation);

    let refused = standin_call(port, &token, "POST", &skip("nope"), opened_at(&place), 400).await;
    let why = "there is no step 'nope': the steps are subject, sources, skills, rules, try-it, \
               go-live";
    assert_eq!(refused, json!({ "error": why, "field": "step" }));
    agent.shutdown().await;
}

/// Setting up answering in a place suggests what Subject, Skills and read-only tools, and Try
/// it set (`POST /api/standin/setup/{step}/suggest`), only from the place the flow was opened
/// from, keeping nothing (#1847). With the fake Work IQ CLI, in the group chat Design review:
/// Subject suggests the chat's name and what its recent questions ask about most, and Try it
/// those questions, each once, never Lunch's, whose message Work IQ gives there, nor alice's
/// own or a bot's; in Lunch, only Lunch's. Each read is one Work IQ call on the stand-in's
/// daily budget, in the audit log as the stand-in's, and nothing else is written: not what it
/// read, nor anything in standin.json. Skills and read-only tools needs the flow's topic; once
/// Subject saved it with a brief, it suggests the skill release-notes and the docs server's
/// tool that only reads, never the one that changes things, and the step saves them as
/// suggested. Rules suggests nothing, and a place alice hasn't listed is refused.
#[tokio::test]
async fn the_standin_setup_flow_suggests_from_its_place_only_on_the_standins_budget() {
    use proofkin::mcp::McpServer;
    use proofkin::workiq::audit::{FILE, read};

    const DESIGN: &str = "19:design@thread.v2";
    const LUNCH: &str = "19:lunch@thread.v2";

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_in_mode(&profile, "setup");
    let docs = serve_docs_mcp().await;
    profile
        .update_shares(|shares| {
            shares.remove_mcp("app", "team-wiki")?;
            shares.remove_mcp("app", "tickets")?;
            shares.add_mcp("app", "docs", McpServer::remote(&docs, false))
        })
        .unwrap();
    standin_two_topics(port, &token).await;
    let chats = json!({ "chats": [
        { "id": DESIGN, "name": "Design review", "kind": "group" },
        { "id": LUNCH, "name": "Lunch", "kind": "group" },
    ]});
    standin_call(port, &token, "PUT", "/api/standin/listening", chats, 200).await;
    let (design, lunch) = (json!({ "chat": DESIGN }), json!({ "chat": LUNCH }));
    for place in [&design, &lunch] {
        let open = opened_at(place);
        standin_call(port, &token, "POST", "/api/standin/setup", open, 200).await;
    }
    let suggest = |step: &str| format!("/api/standin/setup/{step}/suggest");
    let before = profile_files(&profile.dir);

    let path = suggest("subject");
    let flow = standin_call(port, &token, "POST", &path, opened_at(&design), 200).await;
    assert_eq!(flow["step"], "subject", "{flow}");
    let suggested = &flow["suggested"];
    let subject =
        "Design review: questions about payments release ship, design docs pages and backup IC";
    assert_eq!(suggested["subject"], subject, "{flow}");
    let asked = json!([
        { "subject": "payments release ship", "questions": 2 },
        { "subject": "design docs pages", "questions": 1 },
        { "subject": "backup IC", "questions": 1 },
    ]);
    assert_eq!(suggested["asked"], asked);
    let shown = "4 questions in the group chat \"Design review\" in the last 30 days, read in 1 \
                 Work IQ call on the stand-in's daily budget";
    let read_there = json!({
        "questions": 4, "messages": 6, "dropped": 1, "calls": 1, "days": 30, "notes": [],
        "shown": shown,
    });
    assert_eq!(suggested["read"], read_there);

    let path = suggest("try-it");
    let flow = standin_call(port, &token, "POST", &path, opened_at(&design), 200).await;
    let questions = json!([
        "When does the payments release ship?",
        "Where are the design docs and pages?",
        "Who is the backup IC this week?",
    ]);
    assert_eq!(flow["suggested"]["questions"], questions, "{flow}");
    assert_eq!(flow["suggested"]["read"]["calls"], 1);

    let path = suggest("subject");
    let flow = standin_call(port, &token, "POST", &path, opened_at(&lunch), 200).await;
    let suggested = &flow["suggested"];
    assert_eq!(suggested["subject"], "Lunch: questions about canteen open");
    assert_eq!(suggested["read"]["questions"], 1, "{flow}");

    let audit = profile.dir.join(FILE);
    let entries = read(&audit).unwrap();
    assert_eq!(entries.len(), 3, "{entries:?}");
    for entry in &entries {
        let call = (
            entry.tool.as_str(),
            entry.purpose.as_str(),
            entry.outcome.as_str(),
        );
        assert_eq!(call, ("fetch", "stand-in", "ok"));
    }
    let mut after = profile_files(&profile.dir);
    let audited = after.remove(&audit).flatten().unwrap();
    assert_eq!(after, before, "only the Work IQ audit log changed");
    let audited = String::from_utf8(audited).unwrap();
    for said in [
        "payments release",
        "design docs",
        "backup IC",
        "lunch",
        "canteen",
        "mockups",
        "retry",
    ] {
        assert!(!audited.contains(said), "{said}: {audited}");
    }

    let path = suggest("skills");
    let refused = standin_call(port, &token, "POST", &path, opened_at(&design), 400).await;
    assert_eq!(refused["field"], "topic", "{refused}");
    let brief = "Designers ask when the payments release ships, and where its docs and pages are.";
    let subject = json!({ "place": design, "brief": brief, "topic": "payments-release" });
    let setup = "/api/standin/setup/subject";
    standin_call(port, &token, "POST", setup, subject, 200).await;
    let setup_skills = "/api/standin/setup/skills";
    let flow = standin_call(port, &token, "POST", &path, opened_at(&design), 200).await;
    let suggested = &flow["suggested"];
    let words = json!(["designer", "doc", "page", "payment", "release", "ship"]);
    assert_eq!(suggested["words"], words, "{flow}");
    let tool = json!({
        "server": "docs", "tool": "search_pages", "description": "", "words": ["doc", "page"],
    });
    assert_eq!(suggested["tools"], json!([tool]));
    assert_eq!(suggested["mcp"], json!({ "docs": ["search_pages"] }));
    assert_eq!(suggested["unlisted"], json!([]));
    let notes = suggested["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "release-notes");
    let notes = notes.unwrap_or_else(|| panic!("{flow}"));
    assert_eq!(notes["words"], json!(["release"]));
    let picked = json!({ "place": design, "skills": ["release-notes"], "mcp": suggested["mcp"] });
    let saved = standin_call(port, &token, "POST", setup_skills, picked, 200).await;
    assert_eq!(
        saved["topic"]["mcp"],
        json!({ "docs": ["search_pages"] }),
        "{saved}"
    );

    let path = suggest("rules");
    let refused = standin_call(port, &token, "POST", &path, opened_at(&design), 400).await;
    let why = "Rules suggests nothing: Subject, Skills and read-only tools, and Try it do";
    assert_eq!(refused, json!({ "error": why, "field": "step" }));
    let other = json!({ "chat": "19:other@thread.v2" });
    let path = suggest("subject");
    let refused = standin_call(port, &token, "POST", &path, opened_at(&other), 400).await;
    assert_eq!(refused["field"], "place", "{refused}");
    assert_eq!(read(&audit).unwrap().len(), 3, "nothing read when refused");
    agent.shutdown().await;
}

/// Runs the case `name` of Set up answering here (tests/standin_setup.test.cjs, #1847) with
/// `node --test`: the Stand-in dialog's Where it listens and the flow's dialog on the page's own
/// scripts, with the agent played by a fake fetch that answers /api/standin/setup as the web API
/// does. The case must run, once, and pass.
fn standin_setup_case(name: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin_setup.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap", "--test-name-pattern"])
        .arg(format!("^{}$", regex::escape(name)))
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Set up answering here tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name}: {stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 1"),
        "{name} must run once: {stdout}"
    );
}

/// Set up answering here (tests/standin_setup.test.cjs): after Add on a chat in Where it
/// listens, the place's row opens the flow, saving the tab first; each step sends what it sets
/// to its route as the tab that sets it would save it, Subject making a topic with no knowledge
/// and no sources, which the next step says only takes messages until it has some; Sources adds
/// a link and stays, then starts learning; Try it judges the suggested questions in a batch and
/// Continue goes on; going live is refused next to the status in the server's words; Done
/// closes the flow, and the tab and Topics show what it saved.
#[test]
fn the_standin_setup_dialog_opens_after_add_and_saves_each_step_as_its_tab_would() {
    standin_setup_case(
        "Set up answering here after Add saves the place, then each step saves what it sets as \
         its tab would",
    );
}

/// Set up answering here, left with Cancel or Escape at a step, gives focus back to the place's
/// row, which then says Continue set-up and where the flow was left, and reopens it at that
/// step, with what the steps before saved (tests/standin_setup.test.cjs).
#[test]
fn the_standin_setup_dialog_left_at_a_step_reopens_there_from_the_places_row() {
    standin_setup_case(
        "Left at a step, the flow reopens from the place's row at the step where it was left",
    );
}

/// Set up answering here's Done gives the focus back to the place's row already drawn with the
/// note saying the flow finished, before the stand-in is read again, and that note's ID is the
/// place's own, so the row drawn again at another index still names a note in the page
/// (tests/standin_setup.test.cjs, #2778).
#[test]
fn the_standin_setup_rows_note_is_there_as_done_gives_the_focus_back_and_keeps_its_id() {
    standin_setup_case(
        "Done gives the focus back to a row that already says the flow finished, under a note ID \
         of its place's own",
    );
}

/// However Set up answering here closes (Cancel, Escape, Done), the focus the browser gives
/// back to the button that opened it, before the dialog's close event, lands on a row that
/// already says where the flow is (tests/standin_setup.test.cjs, #2778).
#[test]
fn the_standin_setup_rows_note_says_where_the_flow_is_as_the_browser_gives_the_focus_back() {
    standin_setup_case(
        "However the flow closes, the focus the browser gives back lands on a row that already \
         says where the flow is",
    );
}

/// Set up answering here's Skip this step sends each step's skip, which leaves the place as it
/// was; the flow says the step was skipped and goes on, past the last step to finished
/// (tests/standin_setup.test.cjs).
#[test]
fn the_standin_setup_dialog_skips_a_step_and_goes_on() {
    standin_setup_case("Skip skips a step, leaving what it sets as it is, and the flow goes on");
}

/// Set up answering here asks for, and shows, only the suggestions of the place it was opened
/// from: a late answer for a place it was left in doesn't show in another place's flow, and
/// opening it in another place reads that place's anew (tests/standin_setup.test.cjs).
#[test]
fn the_standin_setup_dialog_shows_only_the_suggestions_of_its_place() {
    standin_setup_case("The flow shows only the suggestions of the place it was opened from");
}

/// Set up answering here with the keyboard and a screen reader (tests/standin_setup.test.cjs):
/// the dialog is named, focus moves to each new step's heading, a status line says what became
/// of the step left and which step it is on, each control is named and reached in order, ending
/// with Skip this step, Cancel and the main button, each refusal shows next to its field as an
/// alert with the focus on it, and Escape gives focus back to the place's row.
#[test]
fn the_standin_setup_dialog_works_with_the_keyboard_and_a_screen_reader() {
    standin_setup_case(
        "The flow can be used with the keyboard and a screen reader: names, focus on each step, \
         announcements",
    );
}

/// Set up answering here shows each step's suggestions in it (tests/standin_setup.test.cjs):
/// Subject the suggested subject, what the questions ask about most and what the read did, with
/// Use in the brief; Skills and read-only tools the subject's words, the skill and the tool
/// that only reads, ticked, keeping one unticked; Try it five questions, filled in, keeping one
/// typed.
#[test]
fn the_standin_setup_dialog_shows_each_steps_suggestions() {
    standin_setup_case(
        "Each step shows its suggestions: the subject, the skills and read-only tools, and five \
         questions to try",
    );
}
