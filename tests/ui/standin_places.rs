// The tests of where the stand-in listens: channels and chats, each place's topics and
// thresholds, practicing, going live, and learning from a place.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Where the stand-in listens, through the web UI's API and `proofkin standin channel`, with
/// Work IQ the fake Work IQ CLI's teams and chats. Only with the access token, the API gives a
/// profile without these settings as listening before them, lists the teams, a team's
/// channels and the group and meeting chats (not the 1:1 one; a chat without a topic named by
/// its other members) with a search, refusing a team alice isn't a member of. The channels
/// the tab saves with PUT /api/standin/listening, with their mode and when, are the ones
/// `channel list` shows; a channel the request gets wrong is refused naming its field,
/// changing nothing. The channels `channel add` (looked up through the same fake Work IQ) and
/// `channel remove` change are the ones the API then gives: one added by the CLI listens when
/// alice is mentioned while she is away (and standin.json leaves that out), one looked up
/// again keeps its mode and when, and the chats and mention names stay.
#[tokio::test]
async fn standin_channels_saved_through_the_api_are_the_ones_channel_list_shows_and_back() {
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const PLATFORM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const PAY_GENERAL: &str = "19:paygeneral@thread.tacv2";
    const PLATFORM_GENERAL: &str = "19:platgeneral@thread.tacv2";

    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let (profile, agent, port, token) =
        standin_ui(&profiles, Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_in_mode(&profile, "teams");
    let channel_cli = |args: &[&str]| -> String {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", root.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .args(["standin", "channel"])
            .args(args)
            .args(["--profile", "alice"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "channel {args:?} failed: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    let listening = "/api/standin/listening";
    let channels_path = format!("/api/standin/teams/{PAYMENTS}/channels");
    for (method, path, body) in [
        ("GET", listening, Value::Null),
        ("PUT", listening, json!({})),
        ("GET", "/api/standin/chats", Value::Null),
        ("GET", "/api/standin/teams", Value::Null),
        ("GET", channels_path.as_str(), Value::Null),
    ] {
        let anonymous = call_ui(port, None, method, path, body).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }

    let before = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    let unlisted = &before["unlisted_chats"];
    assert_eq!(unlisted, "one-on-one-and-mentions", "{before}");
    assert_eq!(before["mention_names"], json!([]));
    assert_eq!(before["display_name"], "Alice Smith");
    for list in ["chats", "teams", "channels"] {
        assert_eq!(before[list], json!([]), "{list}");
    }
    let modes: Vec<&Value> = before["options"]["mode"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| &option["id"])
        .collect();
    assert_eq!(modes, ["off", "mentioned", "any-question"]);
    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(state["listening"], before);

    let teams = "/api/standin/teams?search=PAY";
    let found = standin_call(port, &token, "GET", teams, Value::Null, 200).await;
    assert_eq!(
        found["teams"],
        json!([{ "id": PAYMENTS, "name": "Payments" }])
    );
    assert_eq!(found["more"], false);
    let all = standin_call(port, &token, "GET", &channels_path, Value::Null, 200).await;
    let general = json!({
        "team": "Payments", "team_id": PAYMENTS, "channel": "General", "channel_id": PAY_GENERAL
    });
    let releases = json!({
        "team": "Payments", "team_id": PAYMENTS, "channel": "Releases", "channel_id": RELEASES
    });
    // As listed, each also says whether questions there get only take-a-message replies.
    let listed = |channel: &Value, shared: bool| {
        let mut channel = channel.clone();
        channel["take_messages_only"] = if shared {
            json!(
                "Questions there get only take-a-message replies: people outside your \
                 organization can read this channel (it is shared with a team that has people \
                 outside your organization)."
            )
        } else {
            Value::Null
        };
        channel
    };
    assert_eq!(
        all["channels"],
        json!([listed(&general, false), listed(&releases, true)]),
        "{all}"
    );
    let searched = format!("{channels_path}?search=rel");
    let found = standin_call(port, &token, "GET", &searched, Value::Null, 200).await;
    assert_eq!(found["channels"], json!([listed(&releases, true)]));
    let stranger = "/api/standin/teams/0a0b0c0d-0000-4000-8000-000000000000/channels";
    let refused = standin_call(port, &token, "GET", stranger, Value::Null, 400).await;
    let why = refused["error"].as_str().unwrap();
    assert!(
        why.contains("among the teams you are a member of"),
        "{refused}"
    );
    let chats = standin_call(port, &token, "GET", "/api/standin/chats", Value::Null, 200).await;
    assert_eq!(
        chats["chats"],
        json!([
            { "id": "19:design@thread.v2", "name": "Design review", "kind": "group" },
            { "id": "19:meeting_sync@thread.v2", "name": "Weekly sync", "kind": "meeting" },
            { "id": "19:lunch@thread.v2", "name": "Megan Bowen, Sam Lee", "kind": "group" }
        ]),
        "{chats}"
    );
    let megan = "/api/standin/chats?search=megan";
    let found = standin_call(port, &token, "GET", megan, Value::Null, 200).await;
    assert_eq!(found["chats"][0]["id"], "19:lunch@thread.v2", "{found}");
    assert_eq!(found["chats"].as_array().unwrap().len(), 1);

    // The tab sends each setting whole: the picked channels with their mode and when.
    let with = |channel: &Value, mode: &str, when: &str| {
        let mut channel = channel.clone();
        channel["mode"] = json!(mode);
        channel["when"] = json!(when);
        channel
    };
    let save = json!({
        "unlisted_chats": "one-on-one-and-mentions",
        "mention_names": ["Belton", "BA"],
        "chats": [{
            "id": "19:design@thread.v2", "name": "Design review", "kind": "group",
            "mode": "any-question", "when": "always"
        }],
        "teams": [],
        "channels": [
            with(&releases, "any-question", "always"),
            with(&general, "mentioned", "away")
        ]
    });
    let saved = standin_call(port, &token, "PUT", listening, save.clone(), 200).await;
    let watched = |listening: &Value| -> Vec<(String, String, String, String)> {
        let channels = listening["channels"].as_array().unwrap();
        let field = |channel: &Value, key: &str| channel[key].as_str().unwrap().to_owned();
        channels
            .iter()
            .map(|c| {
                let name = format!("{} / {}", field(c, "team"), field(c, "channel"));
                (
                    name,
                    field(c, "channel_id"),
                    field(c, "mode"),
                    field(c, "when"),
                )
            })
            .collect()
    };
    let pair = |name: &str, id: &str, mode: &str, when: &str| {
        (
            name.to_owned(),
            id.to_owned(),
            mode.to_owned(),
            when.to_owned(),
        )
    };
    assert_eq!(
        watched(&saved),
        [
            pair("Payments / Releases", RELEASES, "any-question", "always"),
            pair("Payments / General", PAY_GENERAL, "mentioned", "away"),
        ]
    );
    assert_eq!(saved["mention_names"], json!(["Belton", "BA"]));
    let shown = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    assert_eq!(shown, saved);
    let read_while_away = "the agent reads those looked up while you are away";
    assert_eq!(
        channel_cli(&["list"]),
        format!(
            "profile 'alice': the stand-in watches 2 Teams channels for @mentions of you; \
             {read_while_away}\n  Payments / Releases: team {PAYMENTS}, channel {RELEASES}; \
             any question to the group, always\n  Payments / General: team {PAYMENTS}, \
             channel {PAY_GENERAL}\n"
        )
    );

    let file = profile.standin_path();
    let kept = std::fs::read(&file).unwrap();
    let mut wrong = save;
    wrong["channels"][1]["channel_id"] = json!("../messages");
    wrong["mention_names"] = json!(["Sam"]);
    let refused = standin_call(port, &token, "PUT", listening, wrong, 400).await;
    assert_eq!(refused["field"], "channels[1].channel_id", "{refused}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        kept,
        "a refused save changed the file"
    );

    let added = channel_cli(&["add", "platform", "GENERAL"]);
    assert!(added.contains("now watches"), "{added}");
    let removed = channel_cli(&["remove", "Payments", "general"]);
    assert!(
        removed.contains("no longer watches Payments / General"),
        "{removed}"
    );
    let again = channel_cli(&["add", "Payments", "Releases"]);
    assert!(again.contains("still watches"), "{again}");
    assert!(
        again.contains("any question to the group, always"),
        "{again}"
    );
    let after = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    assert_eq!(
        watched(&after),
        [
            pair("Payments / Releases", RELEASES, "any-question", "always"),
            pair("Platform / General", PLATFORM_GENERAL, "mentioned", "away"),
        ]
    );
    assert_eq!(after["channels"][1]["team_id"], PLATFORM);
    assert_eq!(after["channels"][1]["looked_up"], true);
    assert_eq!(after["mention_names"], json!(["Belton", "BA"]));
    assert_eq!(after["chats"], saved["chats"]);
    let config: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(config["channels"][1].get("mode"), None, "{config}");
    assert_eq!(config["channels"][0]["mode"], "any-question", "{config}");
    agent.shutdown().await;
}

/// The Inbox settings' Add to the stand-in (#2564, item 18): POST /api/standin/channels adds a
/// Teams channel to the stand-in as `proofkin standin channel add` does, looked up through the
/// fake Work IQ CLI, only with the access token. It answers the channel with its IDs, that it
/// is new, the channel in words and why questions there get only take-a-message replies;
/// added again, that it replaced the one watched. The channel is then the one `channel list`
/// and GET /api/standin/listening give. A channel it can't find, or a request without the
/// team, is refused in Proofkin's words, changing nothing.
#[tokio::test]
async fn the_inbox_settings_add_a_channel_to_the_stand_in_as_channel_add_does() {
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";

    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let (profile, agent, port, token) =
        standin_ui(&profiles, Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_in_mode(&profile, "teams");
    let path = "/api/standin/channels";
    let releases = json!({ "team": "payments", "channel": "RELEASES" });
    let anonymous = call_ui(port, None, "POST", path, releases.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);

    let added = standin_call(port, &token, "POST", path, releases.clone(), 200).await;
    assert_eq!(
        added["channel"],
        json!({
            "team": "Payments", "team_id": PAYMENTS, "channel": "Releases", "channel_id": RELEASES
        }),
        "{added}"
    );
    assert_eq!(added["replaced"], false);
    let shown = added["shown"].as_str().unwrap();
    assert!(shown.starts_with("Payments / Releases"), "{added}");
    let why = added["take_messages_only"].as_str().unwrap();
    assert!(
        why.starts_with("Questions there get only take-a-message replies"),
        "{added}"
    );
    let again = standin_call(port, &token, "POST", path, releases, 200).await;
    assert_eq!(again["replaced"], true, "{again}");

    let listening = "/api/standin/listening";
    let watched = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    let channels = watched["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 1, "{watched}");
    assert_eq!(channels[0]["channel_id"], RELEASES);
    assert_eq!(channels[0]["looked_up"], true);

    let file = profile.standin_path();
    let kept = std::fs::read(&file).unwrap();
    let nowhere = json!({ "team": "Payments", "channel": "Nowhere" });
    let refused = standin_call(port, &token, "POST", path, nowhere, 400).await;
    let error = refused["error"].as_str().unwrap();
    assert!(error.contains("no channel named \"Nowhere\""), "{refused}");
    let no_team = json!({ "channel": "Releases" });
    let refused = standin_call(port, &token, "POST", path, no_team, 400).await;
    assert_eq!(refused["field"], "team", "{refused}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        kept,
        "a refusal changed the file"
    );
    agent.shutdown().await;
}

/// `proofkin standin channel add` and the Where it listens tab's channels (from the fake Work
/// IQ CLI's teams) say why questions in a channel get only take-a-message replies, from the
/// same check the stand-in makes before answering there: shared with a team of another
/// organization, guests among its members, or members Proofkin can't read. A channel only
/// people in alice's organization can read says nothing, and `channel add` still adds each.
#[tokio::test]
async fn standin_channel_add_and_the_tabs_channels_say_when_only_take_a_message_replies_go_there() {
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const PLATFORM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let (profile, agent, port, token) =
        standin_ui(&profiles, Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_in_mode(&profile, "teams");
    let only = "Questions there get only take-a-message replies: people outside your organization";
    let shared = format!(
        "{only} can read this channel (it is shared with a team that has people outside your \
         organization)."
    );
    let guests = format!("{only} can read this channel (guests are among its members).");
    let unknown = format!("{only} may read this channel (Proofkin couldn't read its members).");

    let says = |answer: &Value| -> Vec<(String, Value)> {
        let channels = answer["channels"].as_array().unwrap();
        let each = channels.iter().map(|channel| {
            let name = channel["channel"].as_str().unwrap().to_owned();
            (name, channel["take_messages_only"].clone())
        });
        each.collect()
    };
    let path = format!("/api/standin/teams/{PAYMENTS}/channels");
    let payments = standin_call(port, &token, "GET", &path, Value::Null, 200).await;
    assert_eq!(
        says(&payments),
        [
            ("General".to_owned(), Value::Null),
            ("Releases".to_owned(), json!(shared)),
        ],
        "{payments}"
    );
    let path = format!("/api/standin/teams/{PLATFORM}/channels");
    let platform = standin_call(port, &token, "GET", &path, Value::Null, 200).await;
    assert_eq!(
        says(&platform),
        [
            ("General".to_owned(), json!(guests)),
            ("Ops".to_owned(), json!(unknown)),
        ],
        "{platform}"
    );

    let channel_add = |team: &str, channel: &str| -> String {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", root.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .args([
                "standin",
                "channel",
                "add",
                team,
                channel,
                "--profile",
                "alice",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "channel add {team} {channel}: {stderr}"
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let inside = channel_add("Payments", "General");
    assert!(inside.contains("now watches"), "{inside}");
    assert!(!inside.contains("take-a-message"), "{inside}");
    for (team, channel, why) in [
        ("Payments", "Releases", &shared),
        ("Platform", "General", &guests),
        ("Platform", "Ops", &unknown),
    ] {
        let added = channel_add(team, channel);
        assert!(added.contains("now watches"), "{added}");
        assert!(added.ends_with(&format!("\n  {why}\n")), "{added}");
    }
    let listening = "/api/standin/listening";
    let saved = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    let watched: Vec<&str> = saved["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["channel_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        watched,
        [
            "19:paygeneral@thread.tacv2",
            "19:releases0a1b2c@thread.tacv2",
            "19:platgeneral@thread.tacv2",
            "19:platops@thread.tacv2",
        ]
    );
    agent.shutdown().await;
}

/// `GET` and `PUT /api/standin/listening` carry what each listed chat, team and channel
/// answers from: its topics (a pick of the stand-in's, named as the stand-in names them, or
/// "all"), what it does with a question off them (null: the default for its mode, which the
/// answer gives too) and its brief, with the stand-in's topics, the Off-subject values and the
/// longest brief among the options. What GET gives, sent back, saves the same. PUT refuses a
/// topic the stand-in doesn't have (listing those it has), topics that aren't "all" or a list,
/// an Off-subject value it doesn't know and a brief over 1,000 characters (counted as
/// characters: 1,000 two-byte ones are fine), each naming its field and changing nothing. A
/// topic removed from the stand-in leaves the pick, which says so.
#[tokio::test]
async fn the_listening_api_saves_each_places_topics_off_subject_and_brief_and_refuses_wrong_ones() {
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const DESIGN: &str = "19:design@thread.v2";

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_two_topics(port, &token).await;
    let listening = "/api/standin/listening";

    let before = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    let options = &before["options"];
    assert_eq!(options["topics"], json!(["payments-release", "onboarding"]));
    assert_eq!(options["max_brief_chars"], 1000);
    let off_subject: Vec<&Value> = options["off_subject"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| &option["id"])
        .collect();
    assert_eq!(off_subject, ["stay-quiet", "take-message"], "{options}");

    let brief = "Designers ask here, mostly about dates.";
    let save = json!({
        "chats": [{
            "id": DESIGN, "name": "Design review", "kind": "group", "mode": "any-question",
            "topics": [" Onboarding "], "off_subject": "take-message", "brief": brief
        }],
        "teams": [{ "id": PAYMENTS, "name": "Payments", "topics": ["payments-release"] }],
        "channels": [{
            "team": "Payments", "team_id": PAYMENTS, "channel": "Releases",
            "channel_id": RELEASES, "mode": "any-question", "topics": "ALL",
            "off_subject": "stay-quiet"
        }]
    });
    let saved = standin_call(port, &token, "PUT", listening, save.clone(), 200).await;
    let chat = &saved["chats"][0];
    assert_eq!(chat["topics"], json!(["onboarding"]), "{saved}");
    assert_eq!(chat["off_subject"], "take-message");
    assert_eq!(chat["off_subject_default"], "stay-quiet");
    assert_eq!(chat["brief"], brief);
    assert_eq!(chat["removed_topics"], json!([]));
    let shown = chat["shown"].as_str().unwrap();
    let answers = "; answers from onboarding; off-subject questions: take a message; with a brief";
    assert!(shown.ends_with(answers), "{shown}");
    let team = &saved["teams"][0];
    assert_eq!(team["topics"], json!(["payments-release"]), "{saved}");
    assert_eq!(team["off_subject"], Value::Null);
    assert_eq!(team["off_subject_default"], "take-message");
    assert_eq!(team["brief"], "");
    let channel = &saved["channels"][0];
    assert_eq!(channel["topics"], "all", "{saved}");
    assert_eq!(channel["off_subject"], "stay-quiet");
    let file = profile.standin_path();
    let config: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        config["chats"][0]["topics"],
        json!(["onboarding"]),
        "{config}"
    );
    assert_eq!(config["chats"][0]["brief"], brief);
    assert_eq!(config["teams"][0].get("off_subject"), None, "{config}");
    assert_eq!(
        standin_call(port, &token, "GET", listening, Value::Null, 200).await,
        saved
    );

    // Sent back as GET gives it, with only the fields saving takes, it saves the same.
    let sent = |list: &str, keys: &[&str]| -> Value {
        let entries = saved[list].as_array().unwrap().iter().map(|entry| {
            let kept: serde_json::Map<String, Value> = keys
                .iter()
                .map(|key| (key.to_string(), entry[*key].clone()))
                .collect();
            Value::Object(kept)
        });
        Value::Array(entries.collect())
    };
    let answers = ["mode", "when", "topics", "off_subject", "brief"];
    let back = json!({
        "chats": sent("chats", &[&["id", "name", "kind"][..], &answers].concat()),
        "teams": sent("teams", &[&["id", "name"][..], &answers].concat()),
        "channels": sent(
            "channels",
            &[&["team", "team_id", "channel", "channel_id"][..], &answers].concat()
        ),
    });
    let kept = std::fs::read(&file).unwrap();
    let again = standin_call(port, &token, "PUT", listening, back, 200).await;
    assert_eq!(again, saved);
    assert_eq!(std::fs::read(&file).unwrap(), kept);

    let too_long = "é".repeat(1001);
    let refusals = [
        (
            "/chats/0",
            "topics",
            json!(["onboarding", "payroll"]),
            "chats[0].topics",
            "the stand-in has no topic 'payroll' (see proofkin standin topic list); its topics \
             are payments-release, onboarding"
                .to_owned(),
        ),
        (
            "/teams/0",
            "topics",
            json!("some"),
            "teams[0].topics",
            "teams[0].topics is \"all\" or a list of the stand-in's topics, not \"some\""
                .to_owned(),
        ),
        (
            "/teams/0",
            "off_subject",
            json!("ignore"),
            "teams[0].off_subject",
            "teams[0].off_subject is stay-quiet or take-message, not \"ignore\"".to_owned(),
        ),
        (
            "/channels/0",
            "brief",
            json!(too_long),
            "channels[0].brief",
            "a brief has at most 1000 characters, not 1001".to_owned(),
        ),
    ];
    for (entry, key, value, field, error) in refusals {
        let mut wrong = save.clone();
        wrong.pointer_mut(entry).unwrap()[key] = value;
        let refused = standin_call(port, &token, "PUT", listening, wrong, 400).await;
        assert_eq!(refused, json!({ "error": error, "field": field }));
        assert_eq!(
            std::fs::read(&file).unwrap(),
            kept,
            "{field} changed the file"
        );
    }
    let mut longest = save.clone();
    longest["channels"][0]["brief"] = json!("é".repeat(1000));
    let saved = standin_call(port, &token, "PUT", listening, longest, 200).await;
    assert_eq!(saved["channels"][0]["brief"], json!("é".repeat(1000)));

    let removed = "/api/standin/topics/onboarding";
    standin_call(port, &token, "DELETE", removed, Value::Null, 200).await;
    let after = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    assert_eq!(after["chats"][0]["topics"], json!([]), "{after}");
    assert_eq!(after["chats"][0]["removed_topics"], json!(["onboarding"]));
    let shown = after["chats"][0]["shown"].as_str().unwrap();
    let left = "answers from no topic, so it only takes messages (onboarding left it when it was \
                removed from the stand-in)";
    assert!(shown.contains(left), "{shown}");
    assert_eq!(after["options"]["topics"], json!(["payments-release"]));
    agent.shutdown().await;
}

/// `proofkin standin channel add --topics` (with the fake Work IQ CLI's teams) answers in the
/// channel from the topics it names, as the stand-in names them, or all: refused, before Work
/// IQ is asked and changing nothing, when one isn't the stand-in's, listing those it has.
/// Without `--topics`, the channel has none of its own, so it takes its team's; one looked
/// up again keeps its own.
#[tokio::test]
async fn channel_add_topics_picks_the_standins_topics_and_refuses_one_it_lacks() {
    use proofkin::standin::StandIn;
    use proofkin::standin::listening::PlaceTopics;

    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const PAY_GENERAL: &str = "19:paygeneral@thread.tacv2";

    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let (profile, agent, port, token) =
        standin_ui(&profiles, Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_in_mode(&profile, "teams");
    standin_two_topics(port, &token).await;
    let channel_add = |args: &[&str]| -> std::process::Output {
        std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", root.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .args(["standin", "channel", "add"])
            .args(args)
            .args(["--profile", "alice"])
            .output()
            .unwrap()
    };
    let added = |args: &[&str]| -> String {
        let out = channel_add(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "channel add {args:?}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    let file = profile.standin_path();
    let config = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };

    let kept = std::fs::read(&file).unwrap();
    let log = cli_state.path().join("log.txt");
    let read_log = || std::fs::read_to_string(&log).unwrap_or_default();
    let calls = read_log();
    let out = channel_add(&["Payments", "Releases", "--topics", "onboarding,payroll"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let unknown = "the stand-in has no topic 'payroll' (see proofkin standin topic list); its \
                   topics are payments-release, onboarding";
    assert!(stderr.contains(unknown), "{stderr}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        kept,
        "a refused add changed the file"
    );
    assert_eq!(read_log(), calls, "a refused add asked Work IQ");

    let out = added(&["Payments", "Releases", "--topics", " ONBOARDING "]);
    assert_ne!(read_log(), calls, "channel add didn't look the channel up");
    let shown = format!(
        "\n  Payments / Releases: team {PAYMENTS}, channel {RELEASES}; answers from onboarding\n"
    );
    assert!(out.contains("now watches"), "{out}");
    assert!(out.contains(&shown), "{out}");
    assert_eq!(config()["channels"][0]["topics"], json!(["onboarding"]));

    let team = json!({
        "teams": [{ "id": PAYMENTS, "name": "Payments", "topics": ["payments-release"] }]
    });
    standin_call(port, &token, "PUT", "/api/standin/listening", team, 200).await;
    added(&["Payments", "General"]);
    assert_eq!(config()["channels"][1].get("topics"), None, "{}", config());
    let standin = StandIn::load(&file).unwrap();
    let general = standin.place_in_channel(PAYMENTS, PAY_GENERAL);
    let teams = PlaceTopics::Picked(vec!["payments-release".to_owned()]);
    assert_eq!(general.topics, teams);

    let again = added(&["Payments", "Releases"]);
    assert!(again.contains("still watches"), "{again}");
    assert_eq!(config()["channels"][0]["topics"], json!(["onboarding"]));
    added(&["Payments", "Releases", "--topics", "all"]);
    assert_eq!(config()["channels"][0]["topics"], "all");
    let releases = StandIn::load(&file)
        .unwrap()
        .place_in_channel(PAYMENTS, RELEASES);
    assert_eq!(releases.topics, PlaceTopics::All);
    agent.shutdown().await;
}

/// The Stand-in dialog's Where it listens tab (tests/standin.test.cjs `listening`, on the
/// page's own scripts against alice's web UI, with Work IQ the fake Work IQ CLI's teams and
/// chats): it sits between Topics and Who and limits; shows the channel `proofkin standin
/// channel add` watches as the CLI set it, and Polls (the card's Last poll too) with what the
/// polls read and when, counted by kind with a line per kind or named place, the reads of the
/// last 24 hours folded behind Show reads… (#2784), a keyboard-reachable button opening a
/// table of at most 30 rows, named and in contrast in both themes; lists and searches the
/// group and meeting chats, the teams and a team's channels; adds a chat, a team and a
/// channel, sets each one's mode and when it
/// answers, removes one, and sets the default for chats not listed and the mention names;
/// sets what each place answers from: All topics or a pick of the stand-in's (a channel
/// showing when it takes its team's, as the team's pick says; the pick read from the
/// browser's NodeList, which the fake page's arrays can't stand for, as an array), Off-subject
/// questions following its mode until picked, and a brief with a count of its characters as
/// the API counts them, after trimming; shows a refused mention name and a brief over 1,000
/// characters next to their fields, saving nothing; and saves each setting whole. `channel
/// list` then shows the channels it saved.
#[tokio::test]
async fn the_standin_dialog_sets_where_it_listens_from_the_chats_and_channels_work_iq_lists() {
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const PLATFORM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const PLATFORM_GENERAL: &str = "19:platgeneral@thread.tacv2";

    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let (profile, agent, port, token) =
        standin_ui(&profiles, Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_in_mode(&profile, "teams");
    let channel_cli = |args: &[&str]| -> String {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", root.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .args(["standin", "channel"])
            .args(args)
            .args(["--profile", "alice"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "channel {args:?} failed: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    let added = channel_cli(&["add", "platform", "GENERAL"]);
    assert!(added.contains("now watches"), "{added}");
    let now = Utc::now().timestamp();
    let polls = json!({
        "last": now - 60,
        "service": false,
        "read": [
            { "id": "19:design@thread.v2", "kind": "group", "at": now - 60 },
            {
                "id": PLATFORM_GENERAL, "team": PLATFORM, "kind": "channel", "at": now - 120
            },
            { "id": "19:adele_alice@unq.gbl.spaces", "kind": "one-on-one", "at": now - 180 }
        ]
    });
    let polls_path = proofkin::standin::polls::path(&profile);
    std::fs::write(&polls_path, polls.to_string()).unwrap();
    standin_two_topics(port, &token).await;

    standin_page("listening", port, &token).await;

    let listening = "/api/standin/listening";
    let after = standin_call(port, &token, "GET", listening, Value::Null, 200).await;
    assert_eq!(after["unlisted_chats"], "one-on-one", "{after}");
    assert_eq!(after["mention_names"], json!(["Belton", "BA"]));
    assert_eq!(after["chats"][0]["id"], "19:design@thread.v2", "{after}");
    assert_eq!(
        after["chats"][0]["topics"],
        json!(["onboarding"]),
        "{after}"
    );
    assert_eq!(after["teams"][0]["id"], PAYMENTS, "{after}");
    assert_eq!(after["teams"][0]["mode"], "off", "{after}");
    assert_eq!(after["teams"][0]["topics"], json!(["payments-release"]));
    let brief = after["channels"][1]["brief"].as_str().unwrap();
    assert_eq!(brief.chars().count(), 1000, "{after}");
    let list = channel_cli(&["list"]);
    assert!(
        list.starts_with("profile 'alice': the stand-in watches 2 Teams channels"),
        "{list}"
    );
    assert!(
        list.contains(&format!(
            "\n  Platform / General: team {PLATFORM}, channel {PLATFORM_GENERAL}\n"
        )),
        "{list}"
    );
    assert!(
        list.contains(&format!(
            "\n  Payments / Releases: team {PAYMENTS}, channel {RELEASES}; any question to the \
             group, always; off-subject questions: take a message; with a brief\n"
        )),
        "{list}"
    );
    agent.shutdown().await;
}

/// Stand-in › Topics and Where it listens set post at and draft at (tests/standin.test.cjs
/// `thresholds`): each field shows the default, 80, 50 (and 180 days fresh for a topic), in
/// its place and in its hint until one of its own is typed. Crossed thresholds and one over
/// 100 are refused next to their field in the server's words, keeping what was typed and
/// saving nothing; a topic's are saved, listed with it and emptied back to the defaults; a
/// listed chat's thresholds set by the API show, change, and stay when another setting is
/// saved. The fields are labelled, tied to their hints and errors, and in keyboard order.
#[tokio::test]
async fn the_standin_topics_and_places_set_post_at_and_draft_at_showing_the_defaults() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_two_topics(port, &token).await;
    let design = json!({ "chats": [{
        "id": "19:design@thread.v2", "name": "Design review", "kind": "group",
        "post_at": 90, "draft_at": 70,
    }]});
    standin_call(port, &token, "PUT", "/api/standin/listening", design, 200).await;

    standin_page("thresholds", port, &token).await;

    let standin = proofkin::standin::StandIn::load(&profile.standin_path()).unwrap();
    let topic = standin
        .topics
        .iter()
        .find(|t| t.name == "payments-release")
        .unwrap();
    assert_eq!(
        (topic.post_at, topic.draft_at, topic.fresh_days),
        (None, None, None)
    );
    agent.shutdown().await;
}

/// The places alice's stand-in practices in (see [`standin_practiced`]): Design review's
/// chat and the team Payments' ID.
const PRACTICE_CHAT: &str = "19:design@thread.v2";
const PRACTICE_TEAM: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";

/// Gives alice's stand-in, through her web UI at `port` with its access `token`, the topic
/// payments-release and four places, then writes what practicing there left:
/// - Design review (a group chat), in practice, with 10 graded answers, 9 of them passed: it
///   meets the bar to go live;
/// - Weekly sync (a meeting chat), in practice, with 3 graded answers, all passed;
/// - Release crew (a group chat), live, nothing graded;
/// - the team Payments, in practice, with 4 graded answers, sent back to practice two hours
///   ago by run 5e5e5e5e, which passed 3 of its 4 cases after a change to payments-release;
///
/// with Teams replies on; the runs 5e5e5e5e (Payments, then live) and, an hour ago, 6f6f6f6f
/// (Design review, in practice, 2 of 2 passed); and her log as [`standin_logged`] writes it,
/// with three answers the stand-in would have given in Design review, waiting for her grade:
/// 9a9a9a9a from Megan Bowen 90 minutes ago, 9b9b9b9b from Adele Vance 70 minutes ago, naming
/// Megan Bowen for the rest, and 9c9c9c9c from Megan Bowen 50 minutes ago.
async fn standin_practiced(profile: &Profile, port: u16, token: &str) {
    use proofkin::standin::going_live::{self, CaseRun, Failed, Run, SentBack};
    use proofkin::standin::listening::{Listed, PlaceStatus};
    use proofkin::standin::log::{Entry, Posting, Who};
    use proofkin::standin::practice::{self, EvalCase, Grade, Practice};
    use proofkin::standin::{Decision, Source, StandIn};

    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, token, "PUT", pay, topic, 200).await;
    let places = json!({
        "chats": [
            { "id": PRACTICE_CHAT, "name": "Design review", "kind": "group" },
            { "id": "19:weekly@thread.v2", "name": "Weekly sync", "kind": "meeting" },
            { "id": "19:crew@thread.v2", "name": "Release crew", "kind": "group" }
        ],
        "teams": [{ "id": PRACTICE_TEAM, "name": "Payments" }]
    });
    standin_call(port, token, "PUT", "/api/standin/listening", places, 200).await;
    let now = standin_logged(profile);
    let design = Listed::Chat(PRACTICE_CHAT.into());
    let payments = Listed::Team(PRACTICE_TEAM.into());
    let topics = vec!["payments-release".to_owned()];
    let on_track = "Is the payments release on track?";
    StandIn::update(&profile.standin_path(), |standin| {
        standin.teams_replies = true;
        standin.chats[2].status = Some(PlaceStatus::Live);
        standin.sent_back = vec![SentBack {
            place: payments.clone(),
            run: "5e5e5e5e".into(),
            at: now - 7200,
            topics: topics.clone(),
            passed: 3,
            total: 4,
            bar: 80,
            failed: vec![Failed {
                id: "p0p0p0p0".into(),
                question: on_track.into(),
                expected: Decision::Answer,
                got: Decision::TakeMessage,
            }],
        }];
        Ok(())
    })
    .unwrap();

    let case = |id: String, place: &Listed, grade: Grade| EvalCase {
        question: format!("Question {id}?"),
        id,
        at: now - 86_400,
        place: Some(place.clone()),
        topic: "payments-release".into(),
        expected: grade.expected(),
        gist: "It ships on Friday.".into(),
        grade,
    };
    let weekly = Listed::Chat("19:weekly@thread.v2".into());
    let mut cases: Vec<EvalCase> = (0..10)
        .map(|i| {
            let grade = match i {
                9 => Grade::Wrong,
                i if i % 2 == 0 => Grade::Good,
                _ => Grade::SmallEdits,
            };
            case(format!("d{i}"), &design, grade)
        })
        .collect();
    cases.extend((0..3).map(|i| case(format!("w{i}"), &weekly, Grade::Good)));
    cases.extend((0..4).map(|i| case(format!("p{i}"), &payments, Grade::Good)));
    let lines: String = cases
        .iter()
        .map(|case| format!("{}\n", serde_json::to_string(case).unwrap()))
        .collect();
    std::fs::write(practice::cases_path(profile), lines).unwrap();

    let ran = |id: &str, question: &str, expected: Decision, got: Decision| CaseRun {
        id: id.into(),
        question: question.into(),
        expected,
        got,
        topic: (got == Decision::Answer).then(|| "payments-release".into()),
        passed: expected == got,
        reason: if got == Decision::Answer {
            "the topic payments-release answers it".into()
        } else {
            "no topic answers it".into()
        },
    };
    let answer = Decision::Answer;
    let take = Decision::TakeMessage;
    let ship = "When does the payments release ship?";
    let runs = [
        Run {
            id: "5e5e5e5e".into(),
            at: now - 7200,
            topics: topics.clone(),
            place: payments,
            name: "Payments".into(),
            status: PlaceStatus::Live,
            results: vec![
                ran("p0p0p0p0", on_track, answer, take),
                ran("p1p1p1p1", ship, answer, answer),
                ran("p2p2p2p2", "Who signs off the release?", answer, answer),
                ran("p3p3p3p3", "Can I expense a team lunch?", take, take),
            ],
            passed: 3,
            total: 4,
            cases: 4,
            bar: 80,
            sent_back: true,
        },
        Run {
            id: "6f6f6f6f".into(),
            at: now - 3600,
            topics,
            place: design.clone(),
            name: "Design review".into(),
            status: PlaceStatus::Practice,
            results: vec![
                ran("d0", "Question d0?", answer, answer),
                ran("d1", "Question d1?", answer, answer),
            ],
            passed: 2,
            total: 2,
            cases: 10,
            bar: 80,
            sent_back: false,
        },
    ];
    let lines: String = runs
        .iter()
        .map(|run| format!("{}\n", serde_json::to_string(run).unwrap()))
        .collect();
    std::fs::write(going_live::runs_path(profile), lines).unwrap();

    let path = profile.standin_log_path();
    let mut entries: Vec<Entry> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let answered = entries.iter().find(|e| e.id == "a1a1a1a1").unwrap().clone();
    let source = Source {
        title: "Payments release plan".into(),
        link: Some("https://wiki.contoso.com/payments".into()),
        section: Some("Dates".into()),
    };
    let who = |id: &str, name: &str| Who {
        id: id.into(),
        name: name.into(),
    };
    let would =
        |id: &str, ago: u64, asker: Who, question: &str, said: &str, rest: Option<&str>| Entry {
            id: id.into(),
            at: now - ago * 60,
            asker,
            chat: PRACTICE_CHAT.into(),
            question_id: None,
            question: question.into(),
            reply: Some(format!("Alice's stand-in (AI): {said}")),
            sources: vec![source.clone()],
            posting: Some(Posting::Practice),
            practice: Some(Practice {
                place: Some(design.clone()),
                topic: "payments-release".into(),
                answer: said.into(),
                sources: vec![source.clone()],
                ask_for_rest: rest.map(Into::into),
                graded: None,
            }),
            ..answered.clone()
        };
    let megan = || who("megan@contoso.com", "Megan Bowen");
    entries.extend([
        would(
            "9a9a9a9a",
            90,
            megan(),
            ship,
            "The payments release ships on Friday.",
            None,
        ),
        would(
            "9b9b9b9b",
            70,
            who("adele@contoso.com", "Adele Vance"),
            on_track,
            "It is on track for Friday.",
            Some("Megan Bowen"),
        ),
        would(
            "9c9c9c9c",
            50,
            megan(),
            "Who reviews the billing service?",
            "The billing team reviews it.",
            None,
        ),
    ]);
    let lines: String = entries
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();
}

/// Waiting for you lists what the stand-in would have answered where it practices
/// (tests/standin.test.cjs `practice`): the question, the answer from its topic with its
/// sources, whom it would name for the rest, and Grade… in place of Answer… and Done; the log
/// says it posted nothing and has no Right or Wrong for it. Grade… opens a dialog: no grade
/// is refused by the grades, in the server's words; Small edits shows the answer to edit, and
/// one unchanged is refused next to it; Wrong takes an optional note in place of the answer
/// and the topic. Each grade, a good or edited one saved to a topic when ticked, leaves the
/// queue, focus going to the next, the log showing it, and becomes an eval case of the place.
#[tokio::test]
async fn the_standin_queue_grades_what_it_would_have_answered_where_it_practices() {
    use proofkin::standin::practice::{self, Grade};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_practiced(&profile, port, &token).await;

    standin_page("practice", port, &token).await;

    let cases: Vec<(String, Grade, String)> = practice::cases(&profile)
        .unwrap()
        .into_iter()
        .filter(|case| case.id.starts_with('9'))
        .map(|case| (case.id, case.grade, case.gist))
        .collect();
    assert_eq!(
        cases,
        [
            (
                "9a9a9a9a".to_owned(),
                Grade::SmallEdits,
                "The payments release ships on Friday, after the design review.".to_owned()
            ),
            (
                "9b9b9b9b".to_owned(),
                Grade::Wrong,
                "Wrong: Megan owns the release dates: it should take a message.".to_owned()
            ),
            (
                "9c9c9c9c".to_owned(),
                Grade::Good,
                "The billing team reviews it.".to_owned()
            ),
        ]
    );
    let faq = profile
        .knowledge()
        .read_if_exists("payments-release")
        .unwrap()
        .unwrap();
    assert!(
        faq.contains("## FAQ: When does the payments release ship?"),
        "{faq}"
    );
    assert!(
        faq.contains("The payments release ships on Friday, after the design review."),
        "{faq}"
    );
    agent.shutdown().await;
}

/// Where it listens shows each place's status in its row (tests/standin.test.cjs
/// `going-live`), with its score under it: Go live is offered only where the place meets the
/// bar and Teams replies are on (which GET /api/standin/listening now says, in
/// `teams_replies`), and elsewhere it says what is missing, in the server's words, Teams
/// replies among them; a live place says so, and one a run sent back to practice says why,
/// with each case that failed. Going live under the bar, from a page out of date, is refused
/// next to its status; Go live saves the place live, leaving the others as they are; Paused
/// is saved too. Who and limits sets the bar, a value the server refuses shown next to its
/// field, and a lower one offers Go live where it now meets it.
#[tokio::test]
async fn the_standin_places_show_their_status_and_score_and_offer_go_live_once_they_meet_the_bar() {
    use proofkin::standin::StandIn;
    use proofkin::standin::listening::PlaceStatus;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_practiced(&profile, port, &token).await;
    let listening = standin_call(
        port,
        &token,
        "GET",
        "/api/standin/listening",
        Value::Null,
        200,
    )
    .await;
    let shown = listening["teams_replies"]["shown"].as_str().unwrap();
    assert!(shown.starts_with("on: "), "{shown}");

    standin_page("going-live", port, &token).await;

    let standin = StandIn::load(&profile.standin_path()).unwrap();
    let statuses: Vec<PlaceStatus> = standin.chats.iter().map(|chat| chat.status()).collect();
    assert_eq!(
        statuses,
        [PlaceStatus::Live, PlaceStatus::Paused, PlaceStatus::Live]
    );
    assert_eq!(standin.teams[0].status(), PlaceStatus::Practice);
    assert_eq!(standin.go_live.least_graded(), 3);
    assert_eq!(standin.go_live.share_passed(), 80);
    agent.shutdown().await;
}

/// Alice's web UI with the stand-in's two topics, listing the group chat Design review and the
/// channel Platform / General, signed in to the fake Work IQ CLI in its teams mode (where a
/// guest is among that channel's members), Learn from this place keeping `learning`. Her
/// profile, agent, port, token and the fake CLI's folders.
async fn standin_learning_ui(
    home: &std::path::Path,
    learning: Value,
) -> (
    Profile,
    Agent,
    u16,
    String,
    (tempfile::TempDir, tempfile::TempDir),
) {
    let (profile, agent, port, token) = standin_ui(home, Arc::new(StandinModel::default())).await;
    let cli = standin_workiq_in_mode(&profile, "teams");
    standin_two_topics(port, &token).await;
    let places = json!({
        "chats": [{ "id": "19:design@thread.v2", "name": "Design review", "kind": "group" }],
        "channels": [{
            "team": "Platform", "team_id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "channel": "General", "channel_id": "19:platgeneral@thread.tacv2"
        }]
    });
    let listening = "/api/standin/listening";
    standin_call(port, &token, "PUT", listening, places, 200).await;
    let path = proofkin::standin::learning::path(&profile);
    std::fs::write(&path, learning.to_string()).unwrap();
    (profile, agent, port, token, cli)
}

/// The run Learn from this place keeps, on Design review over `days` days, in `state`.
fn standin_learning_run(state: &str, days: u32, started: i64, updated: i64) -> Value {
    json!({
        "place": { "chat": "19:design@thread.v2" },
        "name": "the group chat \"Design review\"",
        "days": days,
        "label": "General",
        "started_at": started,
        "updated_at": updated,
        "state": state,
    })
}

/// Where it listens learns from a place (tests/standin.test.cjs `learning`, #1844): the last
/// run says why it ended, out of the stand-in's Work IQ budget, in the server's words; each
/// saved place's row picks it to learn from; Start sends the place, the window (30 days by
/// default) and the people whose answers count, and a missing place, a person who isn't one
/// and a place people outside the organization can read (a guest among a channel's members)
/// are refused next to their fields, nothing starting. Each draft shows its question, answer,
/// who answered and when, the place, its label and a link to the message; Edit saves a new
/// question (a refused one shown next to it), Approve adds the entry to the topic picked, whose
/// sources then list the place's FAQ, and Reject, after asking, deletes the draft, keeping
/// nothing of it.
#[tokio::test]
async fn the_standin_dialog_learns_from_a_listed_place_and_reviews_its_drafts() {
    use proofkin::standin::StandIn;
    use proofkin::standin::sources::Origin;

    let home = tempfile::tempdir().unwrap();
    let now = Utc::now().timestamp();
    let link = "https://teams.microsoft.com/l/message/19:design@thread.v2/1764900000000";
    let draft = |id: u32, question: &str, answer: &str, by: &str, link: Option<&str>| {
        let mut draft = json!({
            "id": id, "place": { "chat": "19:design@thread.v2" },
            "name": "the group chat \"Design review\"", "question": question, "answer": answer,
            "by": by, "answered_at": now - 86_400 * i64::from(id), "label": "General",
            "message": format!("m{id}"),
        });
        if let Some(link) = link {
            draft["link"] = json!(link);
        }
        draft
    };
    let mut run = standin_learning_run("stopped", 30, now - 600, now - 300);
    run["read"] = json!(3);
    run["found"] = json!(3);
    run["drafted"] = json!(3);
    run["why"] = json!("the stand-in's daily Work IQ budget is used up");
    run["stopped_by"] = json!("budget");
    let rejected = "Megan signs the release off on Thursdays.";
    let learning = json!({
        "run": run,
        "drafts": [
            draft(
                1,
                "When does the payments release ship?",
                "It ships on 4 June, after the security review.",
                "Alice Smith",
                Some(link),
            ),
            draft(2, "Who signs off the release?", rejected, "Megan Bowen", None),
            draft(
                3,
                "Where is the release checklist?",
                "In the team wiki, under Releases.",
                "Alice Smith",
                Some(link),
            ),
        ],
        "next_id": 3
    });
    let (profile, agent, port, token, _cli) = standin_learning_ui(home.path(), learning).await;

    standin_page("learning", port, &token).await;

    let kept = std::fs::read_to_string(proofkin::standin::learning::path(&profile)).unwrap();
    assert!(!kept.contains(rejected), "{kept}");
    let standin = StandIn::load(&profile.standin_path()).unwrap();
    let topic = standin
        .topics
        .iter()
        .find(|topic| topic.name == "payments-release")
        .unwrap();
    assert_eq!(topic.sources.len(), 1, "{:?}", topic.sources);
    let source = &topic.sources[0];
    assert!(
        matches!(&source.origin, Origin::Learned { place, .. } if place == "the group chat \"Design review\""),
        "{:?}",
        source.origin
    );
    let faq = profile.knowledge().read(&source.knowledge).unwrap();
    assert!(
        faq.contains("When does the next payments release ship?"),
        "{faq}"
    );
    assert!(!faq.contains(rejected), "{faq}");
    agent.shutdown().await;
}

/// While Learn from this place reads a place (tests/standin.test.cjs `learning-stop`), the
/// section shows its progress in the server's words, with the people whose answers count, and
/// Stop, Start off; Stop asks it to stop before its next read or draft, and the section reads
/// it again until it ended, then says you stopped it. Closing the dialog stops reading again.
#[tokio::test]
async fn the_standin_dialog_shows_a_learning_runs_progress_and_stops_it() {
    use proofkin::standin::learning::{Learning, State, StoppedBy};

    let home = tempfile::tempdir().unwrap();
    let now = Utc::now().timestamp();
    let mut run = standin_learning_run("reading", 7, now - 60, now);
    run["experts"] = json!(["megan@contoso.com"]);
    run["read"] = json!(12);
    let learning = json!({ "run": run, "next_id": 0 });
    let (profile, agent, port, token, _cli) = standin_learning_ui(home.path(), learning).await;
    // The run, as its own task would end it once Alice asks it to stop.
    let ending = profile.clone();
    let ended = tokio::spawn(async move {
        for _ in 0..600 {
            let stopped = Learning::update(&ending, |learning| {
                let Some(run) = learning.run.as_mut().filter(|run| run.stop) else {
                    return Ok(false);
                };
                run.state = State::Stopped;
                run.stopped_by = Some(StoppedBy::Owner);
                run.why = Some("you stopped it".into());
                run.updated_at = Utc::now().timestamp();
                Ok(true)
            })
            .unwrap();
            if stopped {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        false
    });

    standin_page("learning-stop", port, &token).await;

    assert!(ended.await.unwrap(), "the page asked the run to stop");
    agent.shutdown().await;
}

/// Issue #2709: Settings › Stand-in shows the Rule of Two's three legs with the Inbox's handler
/// chips (#2668) on each topic that answers and offers MCP tools, whose note names where its
/// answers wait (the live places listed, and anywhere not listed), and on each live place that
/// answers from one, its own topics or its team's, as the list edits its status, mode and topics.
/// The place's Live then notes "holds answers from topic X: Rule of Two", and how to drop a leg:
/// remove topic X's MCP tools, or keep the place in Practice. A practicing place, one that answers
/// only from topics without tools, and a topic that only takes messages show neither. The queue's
/// card of a draft whose held_by has the reason rule_of_two says "Held: Rule of Two", with its
/// topic and tools (tests/standin_rule_of_two.test.cjs, run in node).
#[test]
fn standin_topics_and_live_places_show_the_rule_of_two_legs_and_held_answers() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin_rule_of_two.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the stand-in's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
