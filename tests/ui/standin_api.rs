// The tests of the stand-in's settings API: what it shows, each setting, and topics and their
// sources.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// `GET /api/standin`, only with the access token, gives the stand-in's configuration as
/// `proofkin standin show` gives it (its text, and each setting with its defaults), whether
/// it would be active now and why not, what topics can pick from (Work IQ left out), and the
/// away state: with away auto, from the Outlook automatic replies as the agent last read them,
/// until when, and why reading them fails. Every stand-in route refuses a request without the
/// token.
#[tokio::test]
async fn the_standin_api_shows_the_configuration_and_the_away_state_only_with_the_token() {
    use proofkin::standin::away::{self, Absence, Failing, Failure, LastRead, Replies};
    use proofkin::standin::{Away, StandIn};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({ "about": "Pay", "knowledge": ["payments-release"] });
    let try_it = json!({ "asker": "adele@contoso.com", "question": "When?" });
    for (method, path, body) in [
        ("GET", "/api/standin", Value::Null),
        ("PUT", "/api/standin", json!({ "enabled": true })),
        ("PUT", "/api/standin/topics/pay", topic),
        ("DELETE", "/api/standin/topics/pay", Value::Null),
        ("POST", "/api/standin/never", json!({ "subject": "travel" })),
        ("DELETE", "/api/standin/never/health", Value::Null),
        ("POST", "/api/standin/try", try_it),
    ] {
        let anonymous = call_ui(port, None, method, path, body).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }
    assert!(!profile.standin_path().exists());

    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    let standin = StandIn::default();
    assert_eq!(state["shown"], standin.describe(&profile), "{state}");
    assert_eq!(state["profile"], "alice");
    assert_eq!(state["enabled"], false);
    assert_eq!(state["active"], false);
    assert_eq!(inactive_ids(&state), ["off", "not-away", "no-topics"]);
    assert_eq!(state["inactive"][1]["reason"], "you are not away");
    let away = &state["away"];
    assert_eq!(away["setting"], "auto", "{state}");
    assert_eq!(away["from"], "automatic-replies");
    assert_eq!(away["away"], false);
    assert_eq!(away["until"], Value::Null);
    assert_eq!(away["read"], Value::Null);
    assert_eq!(away["shown"], Absence::now(Away::Auto, &profile).shown);
    assert_eq!(state["label"]["text"], "Alice Smith's stand-in (AI)");
    assert_eq!(state["label"]["default"], true);
    assert_eq!(state["audience"]["shown"], "everyone");
    assert_eq!(state["escalation"], Value::Null);
    assert_eq!(state["limits"]["per_asker_per_day"], 5);
    assert_eq!(state["limits"]["chat_cooldown"], "10m");
    assert_eq!(state["labels"]["labels"], json!(["General", "Public"]));
    assert_eq!(state["retention"]["days"], 30);
    let defaults = json!(proofkin::standin::DEFAULT_NEVER);
    assert_eq!(state["never"]["subjects"], defaults);
    assert_eq!(state["never"]["default"], true);
    assert_eq!(state["model"]["problem"], Value::Null, "{state}");
    assert_eq!(state["topics"], json!([]));
    let offer = &state["offer"];
    let names = |list: &Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|item| item["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let knowledge = names(&offer["knowledge"]);
    assert_eq!(knowledge, ["onboarding", "payments-release"]);
    assert!(names(&offer["skills"]).contains(&"release-notes".to_owned()));
    assert_eq!(names(&offer["mcp"]), ["team-wiki", "tickets"], "{offer}");
    let tools = json!(["get_ticket", "search_tickets"]);
    assert_eq!(offer["mcp"][1]["tools"], tools);

    let now = Utc::now().timestamp();
    let end = now + 2 * 86_400;
    let read = away::State {
        read: Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3600,
                end,
            },
        }),
        failing: Some(Failing {
            since: now - 30,
            why: Failure::SignIn,
        }),
    };
    read.save(&away::path(&profile)).unwrap();
    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    let absence = Absence::now(Away::Auto, &profile);
    let away = &state["away"];
    assert_eq!(away["away"], true, "{state}");
    assert_eq!(away["from"], "automatic-replies");
    assert_eq!(away["until"], json!(absence.until));
    assert_eq!(away["until_ms"], end * 1000);
    assert_eq!(away["shown"], absence.shown);
    assert_eq!(away["read"]["at_ms"], (now - 60) * 1000);
    assert_eq!(away["read"]["replies"]["status"], "scheduled");
    assert_eq!(away["read"]["replies"]["end_ms"], end * 1000);
    assert_eq!(away["failing"]["since_ms"], (now - 30) * 1000);
    assert_eq!(away["failing"]["why"], "Work IQ needs you to sign in again");
    assert_eq!(inactive_ids(&state), ["off", "no-topics"]);
    assert_eq!(state["shown"], standin.describe(&profile));
    assert!(
        !profile.standin_path().exists(),
        "reading wrote standin.json"
    );
    agent.shutdown().await;
}

/// `PUT /api/standin` changes every setting the `proofkin standin` commands change, as they
/// change them (on and off, away, the label, the audience, escalation, the limits, the
/// sensitivity labels, the model and the retention), keeping the settings it doesn't name,
/// and answers the state, which `GET /api/standin` gives too.
#[tokio::test]
async fn the_standin_api_changes_each_setting_as_the_commands_do() {
    use proofkin::standin::{Away, StandIn};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let change = json!({
        "enabled": true,
        "away": "on",
        "label": "Alice's helper",
        "audience": { "allow": "adele@contoso.com, megan@contoso.com" },
        "escalation": { "name": "Megan Bowen", "teams_user": "megan@contoso.com" },
        "limits": { "per_asker_per_day": 3, "chat_cooldown": "30m" },
        "labels": ["General", "Public", "Confidential"],
        "model": "planner-1",
        "retention": "14d"
    });
    let state = standin_call(port, &token, "PUT", "/api/standin", change, 200).await;
    let mut expected = StandIn {
        enabled: true,
        away: Away::On,
        ..StandIn::default()
    };
    expected.set_label("Alice's helper").unwrap();
    let people = [
        "adele@contoso.com".to_owned(),
        " megan@contoso.com".to_owned(),
    ];
    expected.audience.set_allow(&people).unwrap();
    expected
        .set_escalation("Megan Bowen", Some("megan@contoso.com"))
        .unwrap();
    expected.limits.set(Some(3), Some(1800)).unwrap();
    let labels = ["General", "Public", "Confidential"].map(str::to_owned);
    expected.set_labels(&labels).unwrap();
    expected.set_model("planner-1").unwrap();
    expected.set_retention(14).unwrap();
    let file = profile.standin_path();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["shown"], expected.describe(&profile), "{state}");
    assert_eq!(state["enabled"], true);
    assert_eq!(inactive_ids(&state), ["no-topics"]);
    assert_eq!(state["away"]["from"], "setting");
    assert_eq!(state["away"]["away"], true);
    let hosting = state["polls"]["hosting"].as_str().unwrap_or_default();
    assert!(
        hosting.contains("isn't running as a sign-in service"),
        "{state}"
    );
    assert!(hosting.contains("proofkin service install"), "{state}");
    assert_eq!(state["label"]["text"], "Alice's helper (AI)");
    assert_eq!(state["label"]["set"], "Alice's helper");
    assert_eq!(state["label"]["ai_added"], true);
    assert_eq!(
        state["label"]["default_text"],
        "Alice Smith's stand-in (AI)"
    );
    let only = "only adele@contoso.com, megan@contoso.com";
    assert_eq!(state["audience"]["shown"], only);
    assert_eq!(state["audience"]["allow_count"], 2);
    let allowed = &state["audience"]["allow_people"];
    assert_eq!(allowed[0]["name"], "adele@contoso.com");
    assert_eq!(allowed[0]["email"], "adele@contoso.com");
    assert_eq!(allowed[1]["name"], "Megan Bowen");
    assert_eq!(allowed[1]["email"], "megan@contoso.com");
    let contact = "Megan Bowen (Teams user megan@contoso.com)";
    assert_eq!(state["escalation"]["shown"], contact);
    assert_eq!(state["limits"]["per_asker_per_day"], 3);
    assert_eq!(state["limits"]["chat_cooldown"], "30m");
    assert_eq!(state["model"]["set"], "planner-1");
    assert_eq!(state["retention"]["days"], 14);
    assert_eq!(state["retention"]["default"], false);
    assert_eq!(state["labels"]["default"], false);

    let change = json!({
        "enabled": false,
        "away": "OFF",
        "audience": { "deny": ["sam@fabrikam.com"] },
        "escalation": null,
        "model": "default",
        "agent": "default"
    });
    let state = standin_call(port, &token, "PUT", "/api/standin", change, 200).await;
    expected.enabled = false;
    expected.away = Away::Off;
    let denied = ["sam@fabrikam.com".to_owned()];
    expected.audience.set_deny(&denied).unwrap();
    expected.escalation = None;
    expected.set_model("default").unwrap();
    expected.set_agent(&profile, "default").unwrap();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["agent"]["set"], Value::Null);
    assert_eq!(state["agent"]["shown"], expected.describe_agent(&profile));
    assert_eq!(inactive_ids(&state), ["off", "not-away", "no-topics"]);
    assert_eq!(state["away"]["setting"], "off");
    assert_eq!(state["polls"]["hosting"], Value::Null, "off: no warning");
    assert_eq!(state["polls"]["overdue_ms"], Value::Null);
    assert_eq!(state["audience"]["shown"], "everyone but sam@fabrikam.com");
    assert_eq!(state["escalation"], Value::Null);
    assert_eq!(state["label"]["text"], "Alice's helper (AI)", "kept");

    let everyone = json!({ "audience": { "everyone": true } });
    let state = standin_call(port, &token, "PUT", "/api/standin", everyone, 200).await;
    expected.audience.set_everyone();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["audience"]["shown"], "everyone");
    let shown = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(shown, state);
    agent.shutdown().await;
}

/// The stand-in API refuses a change the `proofkin standin` commands refuse, with the same
/// message, naming the field that is wrong, and changes nothing, even of the settings the
/// same request got right: a retention, a limit or a chat cooldown out of range, no limit, a
/// person who isn't an email address or a Teams user ID, the labels `all`, an escalation
/// contact without a name, a stand-in agent the factory doesn't have, a value of the wrong
/// kind, a setting it doesn't have, and a topic
/// with knowledge the profile doesn't have, Work IQ or a tool its MCP server doesn't allow, a
/// reserved name, nothing it covers, a skill the profile doesn't have, an unknown mode or an
/// expert's name of two lines; removing a topic or a never-answer subject it doesn't have, and
/// an empty subject.
#[tokio::test]
async fn the_standin_api_refuses_an_invalid_change_naming_the_field_and_keeps_the_file() {
    use proofkin::standin::{Audience, Limits, StandIn, Topic, TopicMode, Via};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let label = json!({ "label": "Alice's helper" });
    standin_call(port, &token, "PUT", "/api/standin", label, 200).await;
    let file = profile.standin_path();
    let before = std::fs::read(&file).unwrap();

    let error = |e: anyhow::Error| format!("{e:#}");
    let fresh = StandIn::default;
    let refused_topic = |name: &str, about: &str, knowledge: &str, more: (&[&str], &[&str])| {
        let list =
            |items: &[&str]| -> Vec<String> { items.iter().map(|item| item.to_string()).collect() };
        let (skills, mcp) = more;
        let knowledge = [knowledge.to_owned()];
        let topic = Topic::new(
            name,
            about,
            &knowledge,
            &list(skills),
            &list(mcp),
            TopicMode::Answer,
        )
        .unwrap();
        error(topic.check_via(&profile, Via::Web).unwrap_err())
    };
    let pay = "/api/standin/topics/payments-release";
    let about = "The payments release";
    let none: &[&str] = &[];
    let cases = [
        (
            "PUT",
            "/api/standin",
            json!({ "label": "Changed", "retention": "0d" }),
            "retention",
            proofkin::standin::parse_retention("0d").unwrap_err(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": { "per_asker_per_day": 0 } }),
            "limits.per_asker_per_day",
            error(Limits::default().set(Some(0), None).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": { "chat_cooldown": "30s" } }),
            "limits.chat_cooldown",
            proofkin::standin::parse_cooldown("30s").unwrap_err(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": {} }),
            "limits",
            "give --per-asker-per-day N, --chat-cooldown DURATION or both".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "enabled": true, "audience": { "allow": ["Adele Vance"] } }),
            "audience.allow",
            error(
                Audience::default()
                    .set_allow(&["Adele Vance".to_owned()])
                    .unwrap_err(),
            ),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "labels": "all" }),
            "labels",
            error(fresh().set_labels(&["all".to_owned()]).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "escalation": { "name": " " } }),
            "escalation.name",
            error(fresh().set_escalation(" ", None).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "escalation": { "name": "Megan Bowen", "teams_user": "Megan Bowen" } }),
            "escalation.teams_user",
            error(
                fresh()
                    .set_escalation("Megan Bowen", Some("Megan Bowen"))
                    .unwrap_err(),
            ),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "label": "two\nlines" }),
            "label",
            error(fresh().set_label("two\nlines").unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "enabled": "yes" }),
            "enabled",
            "enabled is true or false".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "away": "sometimes" }),
            "away",
            "away is auto, on or off, not \"sometimes\"".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "label": "Changed", "agent": "no-such-agent" }),
            "agent",
            error(fresh().set_agent(&profile, "no-such-agent").unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "colour": "blue" }),
            "colour",
            "the stand-in has no setting 'colour'".to_owned(),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["missing"] }),
            "knowledge",
            refused_topic("payments-release", about, "missing", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({
                "about": about,
                "knowledge": ["payments-release"],
                "mcp": { "workiq": ["search"] }
            }),
            "mcp",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (none, &["workiq=search"]),
            ),
        ),
        (
            "PUT",
            pay,
            json!({
                "about": about,
                "knowledge": ["payments-release"],
                "mcp": ["tickets=delete_ticket"]
            }),
            "mcp",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (none, &["tickets=delete_ticket"]),
            ),
        ),
        (
            "PUT",
            "/api/standin/topics/never",
            json!({ "about": about, "knowledge": ["payments-release"] }),
            "name",
            refused_topic("never", about, "payments-release", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({ "knowledge": ["payments-release"] }),
            "about",
            refused_topic("payments-release", "", "payments-release", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["payments-release"], "skills": ["nope"] }),
            "skills",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (&["nope"], none),
            ),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["payments-release"], "mode": "sometimes" }),
            "mode",
            "a topic's mode is answer or take-message, not \"sometimes\"".to_owned(),
        ),
        (
            "PUT",
            pay,
            json!({
                "about": about,
                "knowledge": ["payments-release"],
                "expert": "Megan\nBowen"
            }),
            "expert",
            error(
                Topic::new(
                    "payments-release",
                    about,
                    &["payments-release".to_owned()],
                    &[],
                    &[],
                    TopicMode::Answer,
                )
                .unwrap()
                .with_expert("Megan\nBowen")
                .check_via(&profile, Via::Web)
                .unwrap_err(),
            ),
        ),
        (
            "DELETE",
            "/api/standin/topics/nope",
            Value::Null,
            "name",
            error(fresh().remove_topic("nope").unwrap_err()),
        ),
        (
            "POST",
            "/api/standin/never",
            json!({ "subject": " " }),
            "subject",
            error(fresh().add_never(" ").unwrap_err()),
        ),
        (
            "DELETE",
            "/api/standin/never/travel%20plans",
            Value::Null,
            "subject",
            error(fresh().remove_never("travel plans").unwrap_err()),
        ),
    ];
    for (method, path, body, field, message) in cases {
        if method == "PUT" && path.starts_with("/api/standin/topics/") {
            let cli = message.contains("--") || message.contains("proofkin");
            assert!(!cli, "{path}: {message}");
        }
        let refused = standin_call(port, &token, method, path, body, 400).await;
        let expected = json!({ "error": message, "field": field });
        assert_eq!(refused, expected, "{method} {path}");
    }
    let after = std::fs::read(&file).unwrap();
    assert_eq!(after, before, "a refused change was saved");
    agent.shutdown().await;
}

/// The stand-in API adds a topic, picked from what the profile has (knowledge, skills and MCP
/// tools, one by one) with its mode and who knows it, as `proofkin standin topic add` does,
/// replaces the topic of that name, and removes one whatever its case; it adds a never-answer
/// subject once whatever its case, and removes one by its name in the path.
#[tokio::test]
async fn the_standin_api_adds_and_removes_topics_and_never_answer_subjects() {
    use proofkin::standin::{DEFAULT_NEVER, StandIn, Topic, TopicMode};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let file = profile.standin_path();
    let pay = "/api/standin/topics/payments-release";
    let added = json!({
        "about": "The payments release",
        "knowledge": "payments-release",
        "skills": ["release-notes"],
        "mcp": { "tickets": ["get_ticket", " get_ticket"] }
    });
    let state = standin_call(port, &token, "PUT", pay, added, 200).await;
    let topic = Topic::new(
        "payments-release",
        "The payments release",
        &["payments-release".to_owned()],
        &["release-notes".to_owned()],
        &["tickets=get_ticket".to_owned()],
        TopicMode::Answer,
    )
    .unwrap();
    let saved = StandIn::load(&file).unwrap().topics;
    assert_eq!(saved, std::slice::from_ref(&topic));
    let shown = json!([{
        "name": "payments-release",
        "description": "The payments release",
        "knowledge": ["payments-release"],
        "skills": ["release-notes"],
        "mcp": { "tickets": ["get_ticket"] },
        "mode": "answer",
        "expert": null,
        "post_at": null,
        "draft_at": null,
        "fresh_days": null,
        "tone": null,
        "style": null,
        "tone_shown": null,
        "sources": [],
        "confidence_shown": "post at 80 (the default), draft at 50 (the default)",
        "warning": null,
        "only_takes_messages": null,
        "shown": topic.describe()
    }]);
    assert_eq!(state["topics"], shown);
    assert_eq!(inactive_ids(&state), ["off", "not-away"]);

    let replaced = json!({
        "about": "The payments release and its dates",
        "knowledge": ["payments-release"],
        "mcp": ["tickets=search_tickets,get_ticket"],
        "mode": "take-message",
        "expert": " Megan Bowen "
    });
    let state = standin_call(port, &token, "PUT", pay, replaced, 200).await;
    let topics = StandIn::load(&file).unwrap().topics;
    assert_eq!(topics.len(), 1, "{state}");
    assert_eq!(topics[0].mode, TopicMode::TakeMessage);
    assert_eq!(topics[0].skills, Vec::<String>::new());
    assert_eq!(topics[0].expert.as_deref(), Some("Megan Bowen"));
    let tools = json!({ "tickets": ["search_tickets", "get_ticket"] });
    assert_eq!(state["topics"][0]["mcp"], tools);
    assert_eq!(state["topics"][0]["mode"], "take-message");
    assert_eq!(state["topics"][0]["expert"], "Megan Bowen");
    let listed = state["topics"][0]["shown"].as_str().unwrap();
    assert!(listed.ends_with("\n  expert     Megan Bowen\n"), "{listed}");

    // The tone of its replies and a style note, trimmed; a tone it doesn't know is refused,
    // naming the field and changing nothing.
    let toned = json!({
        "about": "The payments release and its dates",
        "knowledge": ["payments-release"],
        "tone": "Friendly",
        "style": " Use dates, not weekdays ",
    });
    let state = standin_call(port, &token, "PUT", pay, toned, 200).await;
    assert_eq!(state["topics"][0]["tone"], "friendly");
    assert_eq!(state["topics"][0]["style"], "Use dates, not weekdays");
    let tone = "friendly; style note: \"Use dates, not weekdays\"";
    assert_eq!(state["topics"][0]["tone_shown"], tone);
    let before = std::fs::read_to_string(&file).unwrap();
    let sarcastic = json!({
        "about": "The payments release",
        "knowledge": ["payments-release"],
        "tone": "sarcastic",
    });
    let refused = standin_call(port, &token, "PUT", pay, sarcastic, 400).await;
    assert_eq!(refused["field"], "tone", "{refused}");
    let why = "tone is professional, friendly or brief, not \"sarcastic\"";
    assert_eq!(refused["error"], why);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    let onboarding = json!({
        "about": "Joining the team",
        "knowledge": ["onboarding"],
        "mcp": { "team-wiki": ["search_pages"] }
    });
    let path = "/api/standin/topics/onboarding";
    let state = standin_call(port, &token, "PUT", path, onboarding, 200).await;
    assert_eq!(state["topics"].as_array().unwrap().len(), 2);
    let removed = "/api/standin/topics/ONBOARDING";
    let state = standin_call(port, &token, "DELETE", removed, Value::Null, 200).await;
    let topics = StandIn::load(&file).unwrap().topics;
    let names: Vec<&str> = topics.iter().map(|topic| topic.name.as_str()).collect();
    assert_eq!(names, ["payments-release"], "{state}");

    let never = "/api/standin/never";
    let travel = json!({ "subject": " travel plans " });
    standin_call(port, &token, "POST", never, travel, 200).await;
    let again = json!({ "subject": "Travel Plans" });
    standin_call(port, &token, "POST", never, again, 200).await;
    let hr = "/api/standin/never/hr%20MATTERS";
    let state = standin_call(port, &token, "DELETE", hr, Value::Null, 200).await;
    let mut subjects: Vec<String> = DEFAULT_NEVER
        .iter()
        .filter(|subject| **subject != "HR matters")
        .map(|subject| subject.to_string())
        .collect();
    subjects.push("travel plans".to_owned());
    assert_eq!(StandIn::load(&file).unwrap().never_subjects(), subjects);
    assert_eq!(state["never"]["subjects"], json!(subjects));
    assert_eq!(state["never"]["default"], false);
    agent.shutdown().await;
}

/// The stand-in API adds, lists, refreshes and removes a topic's sources, as `proofkin standin
/// source` does: a file is kept as a private knowledge base topic the topic answers from; a
/// refresh replaces its text, and one that fails keeps the last copy and says why; it refuses,
/// naming the field and keeping nothing, a topic the stand-in doesn't have, a link it doesn't
/// fetch, and weekly refresh of a file.
#[tokio::test]
async fn the_standin_api_adds_refreshes_and_removes_a_topics_sources() {
    use proofkin::knowledge::scope::Scope;
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let pay = "/api/standin/topics/payments-release";
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let sources = format!("{pay}/sources");
    let listed = standin_call(port, &token, "GET", &sources, Value::Null, 200).await;
    assert_eq!(listed["sources"], json!([]));
    assert_eq!(
        (listed["max_sources"].clone(), listed["max_chars"].clone()),
        (json!(20), json!(64_000))
    );

    let file = |name: &str, text: &str| json!({ "name": name, "data": data_encoding::BASE64.encode(text.as_bytes()) });
    let notes = json!({ "file": file("notes.md", "The release ships on 4 June.") });
    let added = standin_call(port, &token, "POST", &sources, notes, 200).await;
    let knowledge = "payments-release-source-1";
    assert_eq!(added["added"]["id"], 1, "{added}");
    assert_eq!(
        added["added"]["origin"],
        json!({ "kind": "file", "name": "notes.md" })
    );
    assert_eq!(added["added"]["knowledge"], knowledge);
    assert_eq!(added["added"]["chars"], 28);
    assert_eq!(added["added"]["reads_again"], false);
    assert_eq!(added["sources"].as_array().unwrap().len(), 1);
    let kb = profile.knowledge();
    assert!(kb.read(knowledge).unwrap().contains("ships on 4 June"));
    assert_eq!(kb.sharing(knowledge).unwrap().scope, Scope::Private);
    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(
        state["topics"][0]["knowledge"],
        json!(["payments-release", knowledge])
    );
    assert_eq!(state["topics"][0]["sources"][0]["id"], 1);

    let before = std::fs::read(profile.standin_path()).unwrap();
    let refusals = [
        (
            "/api/standin/topics/nope/sources".to_owned(),
            json!({ "link": "https://wiki.contoso.com/" }),
            "topic",
            "the stand-in has no topic 'nope' (see proofkin standin topic list)",
        ),
        (
            sources.clone(),
            json!({ "link": "ftp://wiki.contoso.com/" }),
            "link",
            "a ftp: link isn't fetched: only http and https links are",
        ),
        (
            sources.clone(),
            json!({ "file": file("a.md", "A."), "weekly": true }),
            "weekly",
            "a file is read only when you give it, so it isn't refreshed each week: refresh it \
             by giving it again",
        ),
    ];
    for (path, body, field, why) in refusals {
        let refused = standin_call(port, &token, "POST", &path, body, 400).await;
        assert_eq!(
            (refused["field"].as_str(), refused["error"].as_str()),
            (Some(field), Some(why))
        );
    }
    assert_eq!(std::fs::read(profile.standin_path()).unwrap(), before);

    let refresh = format!("{sources}/1/refresh");
    let refused = standin_call(port, &token, "POST", &refresh, Value::Null, 400).await;
    let why = "the file notes.md is read only when you give it: give it again to refresh it";
    assert_eq!(
        (refused["field"].as_str(), refused["error"].as_str()),
        (Some("source"), Some(why))
    );
    let again = json!({ "file": file("notes.md", "The release ships on 11 June.") });
    let done = standin_call(port, &token, "POST", &refresh, again, 200).await;
    assert_eq!(done["refreshed"]["failed"], Value::Null, "{done}");
    let text = kb.read(knowledge).unwrap();
    assert!(
        text.contains("ships on 11 June") && !text.contains("4 June"),
        "{text}"
    );
    let broken = json!({ "file": file("notes.pdf", "not a PDF") });
    let failed = standin_call(port, &token, "POST", &refresh, broken, 400).await;
    assert_eq!(failed["field"], "refresh");
    let why = failed["error"].as_str().unwrap();
    assert!(
        why.starts_with("notes.pdf is named as a PDF but isn't one"),
        "{why}"
    );
    assert_eq!(failed["sources"][0]["failed"]["why"], why);
    assert_eq!(kb.read(knowledge).unwrap(), text, "it keeps the last copy");

    let one = format!("{sources}/1");
    let refused = standin_call(port, &token, "PUT", &one, json!({ "weekly": true }), 400).await;
    assert_eq!(refused["field"], "weekly");
    let removed = standin_call(port, &token, "DELETE", &one, Value::Null, 200).await;
    assert_eq!(removed["sources"], json!([]));
    assert!(
        kb.read(knowledge).is_err(),
        "its knowledge base topic is removed"
    );
    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert_eq!(saved.topics[0].knowledge, ["payments-release"]);
    agent.shutdown().await;
}

/// The stand-in API adds a topic for a new subject with no knowledge and no sources yet: the
/// topic list says it only takes messages until it has some, and the command line loads,
/// lists and shows it. Change on it is taken too, and so is a source, which it then answers
/// from: changing it again keeps that source's knowledge. A knowledge base topic it doesn't
/// have is refused in the web UI's words, naming no command line option.
#[tokio::test]
async fn the_standin_api_adds_a_topic_with_no_knowledge_yet_and_then_gives_it_sources() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let path = "/api/standin/topics/tsg-guides";
    let added = json!({ "about": "Troubleshooting guides" });
    let state = standin_call(port, &token, "PUT", path, added, 200).await;
    let only = "it has no knowledge or sources yet: until it has some, it only takes messages";
    assert_eq!(state["topics"][0]["knowledge"], json!([]), "{state}");
    assert_eq!(state["topics"][0]["only_takes_messages"], only);
    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert!(saved.topics[0].has_nothing_to_answer_from());
    let warning = "  warning    it only takes messages: it has no knowledge or sources yet\n";
    let listed = saved.describe_topics(&profile);
    assert!(listed.ends_with(warning), "{listed}");
    assert!(saved.describe(&profile).contains(warning));

    let changed =
        json!({ "about": "Troubleshooting guides for the payments service", "knowledge": [] });
    let state = standin_call(port, &token, "PUT", path, changed, 200).await;
    let about = "Troubleshooting guides for the payments service";
    assert_eq!(state["topics"][0]["description"], about);
    assert_eq!(state["topics"][0]["only_takes_messages"], only);

    let missing = json!({ "about": about, "knowledge": ["tsg"] });
    let refused = standin_call(port, &token, "PUT", path, missing, 400).await;
    let why = "the knowledge base has no topic 'tsg': pick one it has, or leave it out and give \
               the topic sources";
    assert_eq!(refused, json!({ "error": why, "field": "knowledge" }));

    let data =
        data_encoding::BASE64.encode(b"Restart the payments worker to end the sign-in loop.");
    let file = json!({ "file": { "name": "sign-in.md", "data": data } });
    let sources = format!("{path}/sources");
    let added = standin_call(port, &token, "POST", &sources, file, 200).await;
    let knowledge = "tsg-guides-source-1";
    assert_eq!(added["added"]["knowledge"], knowledge, "{added}");
    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(state["topics"][0]["knowledge"], json!([knowledge]));
    assert_eq!(state["topics"][0]["only_takes_messages"], Value::Null);

    let again = json!({ "about": about });
    let state = standin_call(port, &token, "PUT", path, again, 200).await;
    assert_eq!(state["topics"][0]["knowledge"], json!([knowledge]));
    assert_eq!(state["topics"][0]["sources"][0]["id"], 1);
    let saved = StandIn::load(&profile.standin_path()).unwrap();
    assert!(!saved.topics[0].has_nothing_to_answer_from());
    assert!(!saved.describe_topics(&profile).contains("warning"));
    agent.shutdown().await;
}
