// The tests of the settings of messages to code owners: the channel they go to, the card, the
// dialog and `proofkin repo notify` that set them, and asking for an approval.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The API's check of a Teams channel (#4783) shows the message, posts it once when the owner
/// confirms that one, and refuses anyone but the owner at this machine.
#[tokio::test]
async fn the_channel_check_api_posts_what_it_showed_once_and_only_for_the_owner_here() {
    const SHOW: &str = "/api/workiq/channel-check";
    const POST: &str = "/api/workiq/channel-check/post";
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "owner");
    let mut owner = Profile::open_in(home.path(), "owner").unwrap();
    sign_in_to_fake_workiq(&mut owner, cli);
    let remote = "tunnel.example";
    owner.add_ui_host(remote, true).unwrap();
    let writes = || {
        std::fs::read_to_string(cli_state.path().join("writes.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect::<Vec<Value>>()
    };
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let channel = json!({ "channel": "Payments/Releases" });

    let anonymous = call_ui(port, None, "POST", SHOW, channel.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let body = channel.to_string();
    let away = request(port, "POST", SHOW, remote, Some(&token), Some(&body)).await;
    assert_eq!(away.status, 403, "{}", away.body);

    let show = || call_ui(port, Some(&token), "POST", SHOW, channel.clone());
    let confirm = |marker: &Value| {
        let body = json!({ "marker": marker });
        call_ui(port, Some(&token), "POST", POST, body)
    };
    let replaced = show().await.json();
    let shown = show().await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let shown = shown.json();
    assert_eq!(shown["account"], "ada@contoso.example", "{shown}");
    assert_eq!(shown["team"], "Payments");
    assert_eq!(shown["channel"], "Releases");
    let stale = confirm(&replaced["marker"]).await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(writes().is_empty(), "nothing is posted before a yes");

    // Refused confirmations of the message shown neither post it nor use up its marker.
    let yes = json!({ "marker": shown["marker"] });
    let anonymous = call_ui(port, None, "POST", POST, yes.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let body = yes.to_string();
    let away = request(port, "POST", POST, remote, Some(&token), Some(&body)).await;
    assert_eq!(away.status, 403, "{}", away.body);
    assert!(writes().is_empty(), "a refused confirmation posts nothing");

    let posted = confirm(&shown["marker"]).await;
    assert_eq!(posted.status, 200, "{}", posted.body);
    assert_eq!(posted.json()["result"], "posted", "{}", posted.body);
    let again = confirm(&shown["marker"]).await;
    assert_eq!(again.status, 409, "{}", again.body);
    let made = writes();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made[0]["arguments"]["jsonBody"], shown["body"]);
    agent.shutdown().await;

    let mut worker = Profile::open_in(home.path(), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let (agent, port, token) = ui_of(home.path(), "helper").await;
    let refused = call_ui(port, Some(&token), "POST", SHOW, channel.clone()).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(writes().len(), 1);
    agent.shutdown().await;
}

const APPROVAL_MESSAGES: &str = "/api/approval-messages";
const APPROVAL_MESSAGES_TEST: &str = "/api/approval-messages/test";
const APPROVAL_MESSAGES_LEAVE_OUT: &str = "/api/approval-messages/leave-out";
const APPROVAL_MESSAGES_ASK: &str = "/api/approval-messages/ask";
const APPROVAL_MESSAGES_CONFIRM: &str = "/api/approval-messages/ask/confirm";
const APPROVAL_MESSAGES_DONT_REMIND: &str = "/api/approval-messages/dont-remind";
const APPROVAL_PEOPLE: &str = "/api/approval-messages/people";
const WEB: &str = "github.com/acme/web";

/// The page of `owner`, signed in to the fake Work IQ, whose folder web takes pull request
/// steps of [`WEB`].
struct ApprovalMessagesPage {
    home: tempfile::TempDir,
    cli_state: tempfile::TempDir,
    _bin: tempfile::TempDir,
    /// The folder web.
    repo: tempfile::TempDir,
    owner: Profile,
    agent: Agent,
    port: u16,
    token: String,
}

impl ApprovalMessagesPage {
    async fn new() -> Self {
        use proofkin::github::{Repo, RepoStore};

        let home = tempfile::tempdir().unwrap();
        let profiles = home.path().join("profiles");
        let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let repo = git_repo();
        let mut owner = Profile::open_in(&profiles, "owner").unwrap();
        let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "owner");
        sign_in_to_fake_workiq(&mut owner, cli);
        // As the Work IQ CLI's sign-in saves the account, without its name and its tenant.
        let account = owner.config.workiq.as_mut().unwrap();
        account.display_name = account.upn.clone();
        account.tenant_id = proofkin::workiq::account::CLI_TENANT.into();
        owner.save().unwrap();
        owner.add_ui_host("tunnel.example", true).unwrap();
        let (_, shares) = owner
            .update_shares(|shares| {
                shares.add_with("web", repo.path(), Access::Full, Default::default(), true)?;
                shares.set_pull_requests("web", true, false)
            })
            .unwrap();
        RepoStore {
            repos: vec![Repo {
                name: "web".into(),
                slug: "acme/web".into(),
                host: "github.com".into(),
                path: shares.get("web").unwrap().path.clone(),
                branch: "main".into(),
            }],
        }
        .save(&owner.repos_path())
        .unwrap();
        let (agent, port, token) = ui_of(&profiles, "owner").await;
        Self {
            home,
            cli_state,
            _bin: bin,
            repo,
            owner,
            agent,
            port,
            token,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Response {
        call_ui(self.port, Some(&self.token), method, path, body).await
    }

    /// Asks `path` with `values` for [`WEB`].
    async fn web(&self, method: &str, path: &str, values: Value) -> Response {
        let mut body = json!({ "repo": WEB });
        for (name, value) in values.as_object().unwrap() {
            body[name] = value.clone();
        }
        self.call(method, path, body).await
    }

    /// Sets `values` for [`WEB`], agreeing to what the page would ask the owner first.
    async fn set(&self, mut values: Value) -> Response {
        let asked = self.web("PUT", APPROVAL_MESSAGES, values.clone()).await;
        if asked.status != 409 {
            return asked;
        }
        values["agreed"] = asked.json()["agree"].clone();
        self.web("PUT", APPROVAL_MESSAGES, values).await
    }

    /// The error of the refusal of `values`, and the field it names.
    async fn refused(&self, method: &str, path: &str, values: Value) -> (String, Value) {
        let shown = values.to_string();
        let answer = self.web(method, path, values).await;
        assert_eq!(answer.status, 400, "{shown}: {}", answer.body);
        let answer = answer.json();
        let error = answer["error"].as_str().unwrap().to_owned();
        (error, answer["field"].clone())
    }

    /// The settings' file and the settings history as they are saved, if they are.
    fn saved(&self) -> [Option<String>; 2] {
        use proofkin::approval_messages::settings::ApprovalMessages;
        use proofkin::settings_history::History;

        [
            ApprovalMessages::path(&self.owner),
            History::path(&self.owner.dir),
        ]
        .map(|path| std::fs::read_to_string(path).ok())
    }

    /// The changes Work IQ was asked for.
    fn writes(&self) -> Vec<Value> {
        std::fs::read_to_string(self.cli_state.path().join("writes.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Whether Work IQ was started at all.
    fn asked_work_iq(&self) -> bool {
        self.cli_state.path().join("log.txt").exists()
    }

    fn sign_out(&self) {
        let mut owner = self.owner.clone();
        owner.config.workiq = None;
        owner.save().unwrap();
    }

    fn mark(&self, name: &str) {
        std::fs::write(self.cli_state.path().join(name), "").unwrap();
    }
}

fn teams_channel(team: &str, channel: &str) -> Value {
    json!({ "team": team, "channel": channel })
}

/// A policy's refusal of a channel's check (#4783) stops the messages to code owners in that
/// channel, and in no other, until a check posts there. Open pages hear of both.
#[tokio::test]
async fn a_channel_check_the_policy_refused_stops_messages_there_until_one_posts() {
    const CHECK: &str = "/api/workiq/channel-check";
    const POST: &str = "/api/workiq/channel-check/post";
    let page = ApprovalMessagesPage::new().await;
    let mut events = ui_events(page.port, "/api/events", &page.token).await;
    let mut heard = async |of: &str| {
        let changed = event_where(&mut events, |event| event["type"] == "approval-messages");
        let heard = tokio::time::timeout(wait(), changed).await;
        assert!(heard.is_ok(), "nothing was heard of {of}");
    };
    let check = async || {
        let channel = json!({ "channel": "Payments/Releases" });
        let shown = page.call("POST", CHECK, channel).await;
        assert_eq!(shown.status, 200, "{}", shown.body);
        let confirm = json!({ "marker": shown.json()["marker"] });
        page.call("POST", POST, confirm).await.json()["result"].clone()
    };
    let web = async || {
        let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
        listed.json()["repos"][0].clone()
    };
    let set = async |values: Value| {
        let set = page.set(values).await;
        assert_eq!(set.status, 200, "{}", set.body);
        set.json()
    };

    let releases = teams_channel("Payments", "Releases");
    let on = set(json!({ "on": true, "channel": releases })).await;
    assert_eq!(on["sends"], true, "{on}");
    heard("the channel").await;

    page.mark("refuse");
    assert_eq!(check().await, "refused");
    heard("the refusal").await;
    let stopped = web().await;
    assert_eq!(
        (&stopped["on"], &stopped["sends"]),
        (&json!(true), &json!(false)),
        "{stopped}"
    );
    let limit = stopped["limits"][0].as_str().unwrap();
    assert!(limit.contains("Work IQ policy doesn't allow"), "{stopped}");

    let general = set(json!({ "channel": teams_channel("Payments", "General") })).await;
    assert_eq!(general["sends"], true, "{general}");
    heard("the other channel").await;
    let back = set(json!({ "channel": releases })).await;
    assert_eq!(back["sends"], false, "{back}");
    heard("the channel again").await;

    std::fs::remove_file(page.cli_state.path().join("refuse")).unwrap();
    assert_eq!(check().await, "posted");
    heard("the post").await;
    let sends = web().await;
    assert_eq!(sends["sends"], true, "{sends}");
    page.agent.shutdown().await;
}

/// Messages to code owners (#4783) are read with the page's access token only, and changed,
/// tested and given a channel only by the owner in a page at this machine: not by a page
/// opened through another address, nor by a digital worker, nor by a file in the repository.
/// Nothing is saved or asked of Work IQ for them.
#[tokio::test]
async fn messages_to_code_owners_are_changed_and_tested_only_by_the_owner_at_this_machine() {
    let page = ApprovalMessagesPage::new().await;
    let settings = json!({ "repos": [{
        "host": "github.com", "slug": "acme/web", "on": true,
        "channel": teams_channel("Payments", "General"),
    }] });
    for dir in [
        page.repo.path().to_owned(),
        page.repo.path().join(".proofkin"),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("approval-messages.json"), settings.to_string()).unwrap();
    }
    let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
    let web = &listed.json()["repos"][0];
    assert_eq!((&web["on"], &web["channel"]), (&json!(false), &Value::Null));
    let teams = "/api/approval-messages/teams";
    let channels = "/api/approval-messages/teams/8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f/channels";
    let body = json!({ "repo": WEB, "on": true, "channel": teams_channel("Payments", "General") });
    let owners = [
        ("PUT", APPROVAL_MESSAGES, body.clone()),
        ("POST", APPROVAL_MESSAGES_TEST, body.clone()),
        ("GET", teams, Value::Null),
        ("GET", channels, Value::Null),
        (
            "POST",
            APPROVAL_MESSAGES_LEAVE_OUT,
            json!({ "repo": WEB, "number": 7 }),
        ),
        (
            "POST",
            APPROVAL_MESSAGES_ASK,
            json!({ "links": ["https://github.com/acme/web/pull/7"] }),
        ),
        ("POST", APPROVAL_MESSAGES_CONFIRM, json!({ "id": "any" })),
    ];
    let preview = "/api/approval-messages/preview";
    let card = "/api/approval-messages/pull?repo=github.com/acme/web&number=7";
    let read = [
        ("GET", card, Value::Null),
        ("GET", APPROVAL_MESSAGES, Value::Null),
        ("POST", preview, body.clone()),
    ];
    for (method, path, body) in owners.iter().chain(&read) {
        let anonymous = call_ui(page.port, None, method, path, body.clone()).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }
    let token = Some(page.token.as_str());
    for (method, path, body) in &owners {
        let body = (!body.is_null()).then(|| body.to_string());
        let host = "tunnel.example";
        let away = request(page.port, method, path, host, token, body.as_deref()).await;
        assert_eq!(away.status, 403, "{method} {path}: {}", away.body);
        let error = away.json()["error"].as_str().unwrap().to_owned();
        assert!(
            error.starts_with("Only the owner at this machine"),
            "{error}"
        );
    }
    let host = "tunnel.example";
    let away = request(page.port, "GET", APPROVAL_MESSAGES, host, token, None).await;
    assert_eq!(away.status, 200, "{}", away.body);
    assert_eq!(away.json()["can_change"], false, "{}", away.body);

    let profiles = page.home.path().join("profiles");
    let mut worker = Profile::open_in(&profiles, "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let (agent, port, token) = ui_of(&profiles, "helper").await;
    for (method, path, body) in owners {
        let refused = call_ui(port, Some(&token), method, path, body).await;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
        assert!(refused.body.contains("digital worker"), "{}", refused.body);
    }
    agent.shutdown().await;

    assert_eq!(page.saved(), [None, None]);
    assert!(!page.asked_work_iq());
    let card = page.call("GET", card, Value::Null).await;
    assert_eq!(card.json()["state"], "none", "{}", card.body);
    page.agent.shutdown().await;
}

/// #4783: the API gives what a pull request's card says of its message, also on Azure Repos, and
/// the list the last messages of each repository. The owner's Not this one leaves out that pull
/// request alone. None of it starts Work IQ.
#[tokio::test]
async fn a_pull_requests_card_gives_its_messages_state_and_takes_not_this_one() {
    let page = ApprovalMessagesPage::new().await;
    let card = async |repo: &str, number: u64| {
        let path = format!("/api/approval-messages/pull?repo={repo}&number={number}");
        let answer = page.call("GET", &path, Value::Null).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        answer.json()
    };
    const AZURE: &str = "dev.azure.com/contoso/Shop/web";
    let line = json!({
        "event": "sending", "id": "one", "at_ms": 1_750_000_000_000_i64, "to": "Payments/General",
        "repo": { "host": "github.com", "slug": "acme/web" },
        "pulls": [
            { "number": 7, "url": "https://github.com/acme/web/pull/7", "head": "a",
              "people": ["Ana Silva"] },
        ],
    });
    let link = "https://teams.microsoft.com/l/message/1";
    let ended = json!({ "event": "ended", "id": "one",
        "outcome": { "result": "sent", "link": link } });
    let log = page.owner.dir.join("approval-messages-sent.jsonl");
    std::fs::write(&log, format!("{line}\n{ended}\n")).unwrap();

    let sent = card(WEB, 7).await;
    assert_eq!(
        (&sent["state"], &sent["link"], &sent["people"]),
        (&json!("sent"), &json!(link), &json!(["Ana Silva"])),
        "{sent}"
    );
    let text = "Sent: asked Ana Silva for approval in Payments/General.";
    assert_eq!(sent["text"], text, "{sent}");
    for (repo, number) in [(WEB, 8), (AZURE, 7)] {
        assert_eq!(card(repo, number).await["state"], "none", "{repo} {number}");
        let body = json!({ "repo": repo, "number": number });
        let left = page.call("POST", APPROVAL_MESSAGES_LEAVE_OUT, body).await;
        assert_eq!(left.status, 200, "{}", left.body);
        assert_eq!(left.json()["state"], "left-out", "{}", left.body);
        assert_eq!(card(repo, number).await, left.json());
    }
    assert_eq!(card(WEB, 7).await, sent);
    assert_eq!(card(WEB, 9).await["state"], "none");
    for wrong in [
        json!({ "repo": WEB, "number": 0 }),
        json!({ "repo": "not a repository", "number": 7 }),
        json!({ "repo": "dev.azure.com/contoso", "number": 7 }),
    ] {
        let shown = wrong.to_string();
        let refused = page.call("POST", APPROVAL_MESSAGES_LEAVE_OUT, wrong).await;
        assert_eq!(refused.status, 400, "{shown}: {}", refused.body);
    }

    let listed = page
        .call("GET", APPROVAL_MESSAGES, Value::Null)
        .await
        .json();
    let messages = listed["repos"][0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{listed}");
    assert_eq!(messages[0]["text"], sent["text"]);
    assert_eq!(
        messages[0]["pulls"],
        json!([{ "number": 7, "url": "https://github.com/acme/web/pull/7" }])
    );
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

/// #4783: Ask for approval answers a page at this machine: the field to correct for a link that
/// is no pull request's and for a repository without a channel, and what isn't ready of one the
/// boss can't read, without a message to confirm. An unknown message sends nothing.
#[tokio::test]
async fn ask_for_approval_answers_the_owners_page_with_the_field_to_correct_or_the_preview() {
    let page = ApprovalMessagesPage::new().await;
    let ask = async |link: &str| {
        let body = json!({ "links": [link] });
        page.call("POST", APPROVAL_MESSAGES_ASK, body).await
    };
    let pull = "https://github.com/acme/web/pull/7";
    for (link, field, why) in [
        (WEB, "links", "isn't a pull request's link"),
        (pull, "channel", "no Teams channel is set"),
    ] {
        let refused = ask(link).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        let refused = refused.json();
        assert_eq!(refused["field"], field, "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }

    let general = json!({ "channel": teams_channel("Payments", "General") });
    let set = page.set(general).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let shown = ask(pull).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let shown = shown.json();
    assert_eq!(
        (&shown["id"], &shown["to"], &shown["not_ready"][0]["number"]),
        (&Value::Null, &json!("Payments/General"), &json!(7)),
        "{shown}"
    );
    let unknown = json!({ "id": "unknown" });
    let refused = page.call("POST", APPROVAL_MESSAGES_CONFIRM, unknown).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("nothing was sent"),
        "{}",
        refused.body
    );
    assert!(page.writes().is_empty());
    page.agent.shutdown().await;
}

/// #4783: a line of the log of sent messages that can't be read takes only the last messages out
/// of the list, which says so: the settings show, and can be changed.
#[tokio::test]
async fn an_unreadable_log_of_sent_messages_hides_only_the_last_messages() {
    let page = ApprovalMessagesPage::new().await;
    let list = async || {
        let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        listed.json()
    };
    assert_eq!(list().await["messages_unread"], Value::Null);
    let log = page.owner.dir.join("approval-messages-sent.jsonl");
    std::fs::write(&log, "{\"event\": \"from a newer release\"}\n{}\n").unwrap();

    let listed = list().await;
    let why = listed["messages_unread"].as_str().unwrap();
    assert!(
        why.contains("the messages sent to code owners can't be read: line 1 of"),
        "{listed}"
    );
    assert_eq!(listed["can_change"], true, "{listed}");
    let web = &listed["repos"][0];
    assert_eq!(
        (&web["repo"], &web["messages"]),
        (&json!(WEB), &json!([])),
        "{listed}"
    );
    page.agent.shutdown().await;
}

/// Turning messages on first checks the channel through Work IQ, as the owner's command: without
/// a channel, for one the account can't find, isn't a member of or can't post in, and without an
/// account, it is refused naming why, and nothing is saved. A channel that passes is saved with
/// its IDs, and one people outside the organization can read is warned of, also after a sign-in
/// through the Work IQ CLI, which doesn't say the organization. Nothing is posted.
#[tokio::test]
async fn messages_to_code_owners_are_on_only_in_a_channel_the_account_may_post_in() {
    use proofkin::workiq::audit::{FILE, read};

    let page = ApprovalMessagesPage::new().await;
    let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed = listed.json();
    assert_eq!(listed["can_change"], true, "{listed}");
    let web = &listed["repos"][0];
    assert_eq!(
        (&web["repo"], &web["on"], &web["channel"], &web["sends"]),
        (&json!(WEB), &json!(false), &Value::Null, &json!(false)),
        "{listed}"
    );
    assert_eq!(web["shown"], "Off: nothing is sent");

    let put = |values| page.refused("PUT", APPROVAL_MESSAGES, values);
    let (error, field) = put(json!({ "on": true })).await;
    assert!(error.contains("need a Teams channel"), "{error}");
    assert_eq!(field, "channel");
    assert!(!page.asked_work_iq());
    for (team, channel, why) in [
        (
            "Payments",
            "Nowhere",
            "no channel \"Payments/Nowhere\" in the teams you are a member of",
        ),
        ("Platform", "Leads", "you aren't a member of it"),
        ("Platform", "Old", "it is archived"),
        // Work IQ doesn't give this one's kind.
        (
            "Platform",
            "Ops",
            "couldn't check that you may post in it: Work IQ answered 404",
        ),
    ] {
        let values = json!({ "on": true, "channel": teams_channel(team, channel) });
        let (error, field) = put(values).await;
        let expected = format!("messages can't be on in {team}/{channel}: {why}");
        assert!(error.starts_with(&expected), "{error}");
        assert_eq!(field, "channel");
    }
    assert_eq!(page.saved(), [None, None]);

    let general = json!({ "on": true, "channel": teams_channel("payments", "general") });
    let on = page.set(general.clone()).await;
    assert_eq!(on.status, 200, "{}", on.body);
    let on = on.json();
    assert_eq!(
        on["channel"],
        json!({
            "team": "Payments",
            "team_id": "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f",
            "channel": "General",
            "channel_id": "19:paygeneral@thread.tacv2",
        })
    );
    assert_eq!((&on["on"], &on["sends"]), (&json!(true), &json!(true)));
    assert_eq!(on["warnings"], json!([]), "{on}");
    let unknown = on["unknown"].as_str().unwrap();
    assert!(
        unknown.contains("isn't known until a message is posted"),
        "{unknown}"
    );
    let shown = on["shown"].as_str().unwrap();
    assert!(shown.starts_with("On, in Payments/General"), "{shown}");
    let listed = page
        .call("GET", APPROVAL_MESSAGES, Value::Null)
        .await
        .json();
    assert_eq!(listed["repos"][0]["channel"], on["channel"], "{listed}");
    assert_eq!(listed["repos"].as_array().unwrap().len(), 1);

    // Another channel while they are on is checked too.
    let shared = json!({ "channel": teams_channel("Payments", "Releases") });
    let shared = page.set(shared).await;
    assert_eq!(shared.status, 200, "{}", shared.body);
    let warning = shared.json()["warnings"][0].as_str().unwrap().to_owned();
    assert!(
        warning.starts_with(
            "Payments/Releases: people outside your organization can read this channel"
        ),
        "{warning}"
    );
    // Without knowing who the owner is, Proofkin can't tell who is outside their organization.
    page.mark("no-me");
    let unsure = json!({ "channel": teams_channel("Payments", "General") });
    let unsure = page.set(unsure).await;
    assert_eq!(unsure.status, 200, "{}", unsure.body);
    let warning = unsure.json()["warnings"][0].as_str().unwrap().to_owned();
    assert!(
        warning.starts_with(
            "Payments/General: people outside your organization may read this channel"
        ),
        "{warning}"
    );
    let before = page.saved();
    put(json!({ "channel": teams_channel("Platform", "Leads") })).await;
    page.sign_out();
    let (error, _) = put(general).await;
    assert!(error.contains("Work IQ is not signed in"), "{error}");
    assert_eq!(page.saved(), before);
    assert!(page.writes().is_empty(), "{:?}", page.writes());
    let mut purposes: Vec<String> = read(&page.owner.dir.join(FILE))
        .unwrap()
        .into_iter()
        .map(|entry| entry.purpose)
        .collect();
    purposes.dedup();
    assert_eq!(
        purposes,
        ["command"],
        "the profile's budget counts them all"
    );
    page.agent.shutdown().await;
}

/// Before messages are on, go to another channel or mention the whole one, the change is
/// answered 409 with what the owner agrees to, its channel already checked: where and as whom
/// they are posted, and that people outside the organization can read them there. Nothing is
/// saved until it comes again with exactly that; what changed since it was shown is asked anew,
/// and what lowers them asks nothing.
#[tokio::test]
async fn messages_to_code_owners_reach_more_only_once_the_owner_agreed_to_what_that_does() {
    let page = ApprovalMessagesPage::new().await;
    let asked = async |values: Value| -> Value {
        let before = page.saved();
        let asked = page.web("PUT", APPROVAL_MESSAGES, values.clone()).await;
        assert_eq!(asked.status, 409, "{values}: {}", asked.body);
        assert_eq!(page.saved(), before, "{values}");
        asked.json()["agree"].clone()
    };
    let says = |agree: &Value, part: &str| {
        let lines = agree.as_array().unwrap().iter();
        let said = lines.filter(|line| line.as_str().unwrap().contains(part));
        assert_eq!(said.count(), 1, "{part}: {agree}");
    };
    let on = json!({ "on": true, "channel": teams_channel("Payments", "General") });
    let general = asked(on).await;
    says(
        &general,
        "Pull requests in github.com/acme/web will post in Payments/General as \
         ada@contoso.example, without asking you about each.",
    );
    says(&general, "isn't known until a message is posted");

    // What was agreed to was said of another channel, that only the organization can read.
    let mut releases = json!({
        "on": true,
        "channel": teams_channel("Payments", "Releases"),
        "agreed": general,
    });
    let agree = asked(releases.clone()).await;
    says(&agree, "will post in Payments/Releases as");
    says(
        &agree,
        "Warning: Payments/Releases: people outside your organization can read this channel",
    );
    releases["agreed"] = agree;
    let set = page.web("PUT", APPROVAL_MESSAGES, releases).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json()["on"], true, "{}", set.body);

    let general = json!({ "channel": teams_channel("Payments", "General") });
    says(
        &asked(general.clone()).await,
        "will post in Payments/General as",
    );
    let mention = json!({ "mention_channel": true });
    let whole = "Each message mentions the whole channel, so Teams can notify everyone in it.";
    let agree = asked(mention.clone()).await;
    says(&agree, whole);
    // The channel they already go to is checked anew, as everyone in it is notified now.
    says(
        &agree,
        "Warning: Payments/Releases: people outside your organization can read this channel",
    );
    says(&agree, "isn't known until a message is posted");
    // Off, they reach no one, whatever else is set.
    for values in [
        json!({ "mention_channel": false }),
        json!({ "on": false }),
        general,
        mention,
    ] {
        let shown = values.to_string();
        let set = page.web("PUT", APPROVAL_MESSAGES, values).await;
        assert_eq!(set.status, 200, "{shown}: {}", set.body);
    }
    says(&asked(json!({ "on": true })).await, whole);
    assert!(page.writes().is_empty(), "{:?}", page.writes());
    page.agent.shutdown().await;
}

/// An invalid value, a repository that isn't connected and a value the settings don't have are
/// refused with why, before Work IQ is asked, and change neither the settings nor their
/// history.
#[tokio::test]
async fn an_invalid_value_for_messages_to_code_owners_changes_nothing() {
    let page = ApprovalMessagesPage::new().await;
    let set = page.set(json!({ "mention_channel": true })).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let before = page.saved();
    assert!(before.iter().all(Option::is_some), "{before:?}");

    for (values, why, field) in [
        (json!({ "on": "yes" }), "invalid type", Value::Null),
        (json!({ "colour": "red" }), "unknown field", Value::Null),
        (
            json!({ "repo": "github.com/acme/other", "on": false }),
            "“github.com/acme/other”: it isn't connected",
            Value::Null,
        ),
        (
            json!({ "channel": { "team": "Payments" } }),
            "a Teams channel needs its name or its ID",
            json!("channel"),
        ),
        (
            json!({ "on": true, "mention_channel": false }),
            "messages to code owners need a Teams channel or mail while they are on",
            json!("channel"),
        ),
    ] {
        let shown = values.to_string();
        let refused = page.refused("PUT", APPROVAL_MESSAGES, values).await;
        assert!(refused.0.contains(why), "{shown}: {}", refused.0);
        assert_eq!(refused.1, field, "{shown}");
    }
    assert_eq!(page.saved(), before);
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

/// Turning messages off and resetting a value need no Work IQ. Restore previous value in the
/// settings history turns them on again only for the owner at this machine, and only once the
/// channel is checked and the owner agreed, as when they are turned on.
#[tokio::test]
async fn messages_to_code_owners_are_turned_off_reset_and_restored_with_the_same_checks() {
    const RESTORE: &str = "/api/settings/history/restore";
    let page = ApprovalMessagesPage::new().await;
    let on = json!({
        "on": true,
        "channel": teams_channel("Payments", "General"),
        "mention_channel": true,
    });
    let on = page.set(on).await;
    assert_eq!(on.status, 200, "{}", on.body);
    page.sign_out();
    let reset = page.set(json!({ "mention_channel": null })).await;
    assert_eq!(reset.status, 200, "{}", reset.body);
    let reset = reset.json();
    assert_eq!(reset["mention_channel"], false, "{reset}");
    assert_eq!(reset["on"], true, "{reset}");
    let off = page.set(json!({ "on": false })).await;
    assert_eq!(off.status, 200, "{}", off.body);
    let off = off.json();
    assert_eq!((&off["on"], &off["sends"]), (&json!(false), &json!(false)));
    assert_eq!(off["unknown"], Value::Null, "no channel was checked: {off}");

    let setting = format!("approval_messages.{WEB}.on");
    let path = format!("/api/settings/history?setting={setting}");
    let history = page.call("GET", &path, Value::Null).await.json();
    let last = &history["settings"][0]["changes"][0];
    assert_eq!(
        (&last["before"], &last["after"], &last["via"]),
        (&json!(true), &json!(false), &json!("web_ui")),
        "{history}"
    );
    let restore = json!({ "setting": setting, "change": last["id"] });
    let before = page.saved();
    let (host, text) = ("tunnel.example", restore.to_string());
    let token = Some(page.token.as_str());
    let away = request(page.port, "POST", RESTORE, host, token, Some(&text)).await;
    assert_eq!(away.status, 403, "{}", away.body);
    let signed_out = page.call("POST", RESTORE, restore.clone()).await;
    assert_eq!(signed_out.status, 400, "{}", signed_out.body);
    assert_eq!(page.saved(), before);

    page.owner.save().unwrap();
    let asked = page.call("POST", RESTORE, restore.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    let agree = asked.json()["agree"].clone();
    let effect = agree[0].as_str().unwrap();
    assert!(
        effect.contains("will post in Payments/General as ada@contoso.example"),
        "{agree}"
    );
    assert_eq!(page.saved(), before);
    let mut agreed = restore.clone();
    agreed["agreed"] = agree;
    let restored = page.call("POST", RESTORE, agreed).await;
    assert_eq!(restored.status, 200, "{}", restored.body);
    let made = &restored.json()["settings"][0]["changes"][0];
    assert_eq!(made["restores"], last["id"], "{}", restored.body);
    let listed = page
        .call("GET", APPROVAL_MESSAGES, Value::Null)
        .await
        .json();
    assert_eq!(listed["repos"][0]["on"], true, "{listed}");
    let again = page.call("POST", RESTORE, restore).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(again.json()["agree"], Value::Null, "{}", again.body);

    // Mentioning the whole channel again while they are on checks it too.
    let setting = format!("approval_messages.{WEB}.mention_channel");
    let path = format!("/api/settings/history?setting={setting}");
    let history = page.call("GET", &path, Value::Null).await.json();
    let reset = &history["settings"][0]["changes"][0]["id"];
    let restore = json!({ "setting": setting, "change": reset });
    let before = page.saved();
    page.sign_out();
    let signed_out = page.call("POST", RESTORE, restore.clone()).await;
    assert_eq!(signed_out.status, 400, "{}", signed_out.body);
    page.owner.save().unwrap();
    let asked = page.call("POST", RESTORE, restore.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    let agree = asked.json()["agree"].clone();
    let said = agree.to_string();
    for part in [
        "mentions the whole channel",
        "isn't known until a message is posted",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(page.saved(), before);
    let mut agreed = restore;
    agreed["agreed"] = agree;
    let restored = page.call("POST", RESTORE, agreed).await;
    assert_eq!(restored.status, 200, "{}", restored.body);
    page.agent.shutdown().await;
}

/// While the file of messages to code owners can't be read, the settings history still lists
/// every setting and restores the others: only their own changes can't be restored, and say why.
#[tokio::test]
async fn unreadable_messages_to_code_owners_leave_the_other_settings_their_history() {
    use proofkin::approval_messages::settings::ApprovalMessages;

    let page = ApprovalMessagesPage::new().await;
    let channel = teams_channel("Payments", "General");
    for values in [
        json!({ "on": true, "channel": channel, "mention_channel": true }),
        json!({ "mention_channel": null }),
    ] {
        let set = page.set(values).await;
        assert_eq!(set.status, 200, "{}", set.body);
    }
    let chat = json!({ "memory_chars": 800 });
    let chat = page.call("POST", "/api/chat/settings", chat).await;
    assert_eq!(chat.status, 200, "{}", chat.body);
    std::fs::write(ApprovalMessages::path(&page.owner), "{").unwrap();

    let history = page.call("GET", "/api/settings/history", Value::Null).await;
    assert_eq!(history.status, 200, "{}", history.body);
    let history = history.json();
    let last = |setting: &str| {
        let settings = history["settings"].as_array().unwrap();
        let found = settings.iter().find(|s| s["setting"] == setting);
        found.unwrap_or_else(|| panic!("{setting}: {history}"))["changes"][0].clone()
    };
    // One was set, the other reset to its default.
    for name in ["on", "mention_channel"] {
        let own = last(&format!("approval_messages.{WEB}.{name}"));
        assert_eq!(own["restorable"], false, "{own}");
        let why = own["why_not"].as_str().unwrap();
        assert!(
            why.starts_with("messages to code owners can't be read: "),
            "{why}"
        );
    }
    let size = last("chat.memory_chars");
    assert_eq!(size["restorable"], true, "{size}");
    let restore = json!({ "setting": "chat.memory_chars", "change": size["id"] });
    let restored = page
        .call("POST", "/api/settings/history/restore", restore)
        .await;
    assert_eq!(restored.status, 200, "{}", restored.body);
    let made = &restored.json()["settings"][0]["changes"][0];
    assert_eq!(made["restores"], size["id"], "{}", restored.body);
    page.agent.shutdown().await;
}

/// Every open page hears that messages to code owners changed, so that it reads them again,
/// whether a page saved them, the CLI did or a value was restored from the settings history.
#[tokio::test]
async fn open_pages_hear_of_each_change_to_messages_to_code_owners_wherever_it_was_made() {
    const RESTORE: &str = "/api/settings/history/restore";
    let page = ApprovalMessagesPage::new().await;
    let mut other = ui_events(page.port, "/api/events", &page.token).await;
    let mut heard = async |on: bool, by: &str| {
        let changed = event_where(&mut other, |event| event["type"] == "approval-messages");
        let heard = tokio::time::timeout(wait(), changed).await;
        assert!(heard.is_ok(), "nothing was heard of the change by {by}");
        let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
        assert_eq!(listed.json()["repos"][0]["on"], on, "{by}: {}", listed.body);
    };
    let on = json!({ "on": true, "channel": teams_channel("Payments", "General") });
    let on = page.set(on).await;
    assert_eq!(on.status, 200, "{}", on.body);
    heard(true, "a page").await;

    let off = ["off", "--repo", WEB];
    repo_notify(page.home.path(), "owner", false, &off)
        .await
        .ok();
    heard(false, "the CLI").await;

    let setting = format!("approval_messages.{WEB}.on");
    let path = format!("/api/settings/history?setting={setting}");
    let history = page.call("GET", &path, Value::Null).await.json();
    let last = &history["settings"][0]["changes"][0]["id"];
    let mut restore = json!({ "setting": setting, "change": last });
    let asked = page.call("POST", RESTORE, restore.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    restore["agreed"] = asked.json()["agree"].clone();
    let restored = page.call("POST", RESTORE, restore).await;
    assert_eq!(restored.status, 200, "{}", restored.body);
    heard(true, "a restore").await;

    // A plan's step had a message sent: the rows and the step's card say so.
    let sending = json!({
        "event": "sending", "id": "one", "at_ms": 1_750_000_000_000_i64, "to": "Payments/General",
        "repo": { "host": "github.com", "slug": "acme/web" },
        "pulls": [{ "number": 7, "url": "https://github.com/acme/web/pull/7", "head": "a",
            "people": ["Ana Silva"] }],
    });
    let log = page.owner.dir.join("approval-messages-sent.jsonl");
    std::fs::write(log, format!("{sending}\n")).unwrap();
    heard(true, "a message sent").await;
    page.agent.shutdown().await;
}

/// An open page hears that a repository's only peer connected or went offline, so that it reads
/// again which repositories there are and what limits them, and hears nothing while that stays.
#[tokio::test]
async fn open_pages_hear_when_the_only_peer_with_a_repository_comes_or_goes() {
    use proofkin::approval_messages::settings::ApprovalMessages;
    use proofkin::github::{Repo, RepoStore};

    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let bob_profile = Profile::open_in(&profiles, "bob").unwrap();
    let folder = home.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    let ((), shares) = bob_profile
        .update_shares(|shares| shares.add("docs", &folder, Access::Full).map(|_| ()))
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "docs".into(),
            path: shares.get("docs").unwrap().path.clone(),
            slug: "acme/docs".into(),
            host: "github.com".into(),
            branch: "main".into(),
        }],
    }
    .save(&bob_profile.repos_path())
    .unwrap();
    let local = |name: &str| {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let (mut owner, mut bob) = (local("owner"), local("bob"));
    let mut grant = signoff_peer("owner", owner.secret_key.public());
    grant.access = Access::Full;
    grant.shares = vec!["docs".into()];
    bob.trust.allow(grant);
    bob.shares = shares;
    bob.repos_path = Some(bob_profile.repos_path());
    bob.executor = Some(Arc::new(Echo));
    let (bob, _events) = Agent::bind(bob).await.unwrap();
    let profile = Profile::open_in(&profiles, "owner").unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(signoff_peer("bob", bob.id()));
            Ok(())
        })
        .unwrap();
    let settings = json!({ "repos": [{
        "host": "github.com", "slug": "acme/docs", "on": true,
        "channel": teams_channel("Payments", "General"),
    }] });
    std::fs::write(ApprovalMessages::path(&profile), settings.to_string()).unwrap();
    owner.trust.allow(signoff_peer("bob", bob.id()));
    let (owner, events) = Agent::bind(owner).await.unwrap();
    let info = UiInfo {
        workspace: profile.dir.clone(),
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let bind = "127.0.0.1:0".parse().unwrap();
    let server = ui::start(owner.clone(), events, info, None, bind)
        .await
        .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();

    let mut page = ui_events(port, "/api/events", token).await;
    let mut heard = async |agents: Value, offline: Value| {
        let changed = |event: &Value| event["type"] == "approval-messages";
        let row = tokio::time::timeout(wait(), async {
            loop {
                event_where(&mut page, changed).await;
                let listed = call_ui(port, Some(token), "GET", APPROVAL_MESSAGES, Value::Null)
                    .await
                    .json();
                let row = listed["repos"][0].clone();
                if row["agents"] == agents && row["offline"] == offline {
                    return row;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the page didn't hear of {agents} and {offline}"));
        let again = event_where(&mut page, changed);
        let again = tokio::time::timeout(Duration::from_millis(2500), again).await;
        assert!(
            again.is_err(),
            "heard again with nothing changed: {again:?}"
        );
        row
    };
    owner.connect(bob.addr()).await.unwrap();
    heard(json!(["bob"]), json!([])).await;
    bob.shutdown().await;
    let away = heard(json!([]), json!(["bob"])).await;
    assert!(
        away["limits"].to_string().contains("may have one: bob"),
        "{away}"
    );
    owner.shutdown().await;
}

/// The preview shows the made-up message with values that aren't saved, and sends nothing. The
/// test message goes nowhere while no channel is set; with one, also one not saved, it is a
/// single mail whose only recipient is the owner, audited with its own purpose, and nothing is
/// posted or saved.
#[tokio::test]
async fn a_test_of_messages_to_code_owners_goes_to_the_owner_only_and_nowhere_without_a_channel() {
    use proofkin::workiq::audit::{FILE, read};

    let page = ApprovalMessagesPage::new().await;
    let (error, field) = page
        .refused("POST", APPROVAL_MESSAGES_TEST, json!({}))
        .await;
    assert_eq!(
        error,
        format!("no Teams channel is set for {WEB}, so nothing was sent: choose one first")
    );
    assert_eq!(field, "channel");

    let values = json!({
        "channel": teams_channel("Payments", "Releases"),
        "mention_channel": true,
    });
    let preview = "/api/approval-messages/preview";
    let shown = page.web("POST", preview, values.clone()).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let shown = shown.json();
    assert_eq!(shown["to"], "Payments/Releases", "{shown}");
    let html = shown["html"].as_str().unwrap();
    assert!(html.contains("<at id=\"0\">Releases</at>"), "{html}");
    let text = shown["text"].as_str().unwrap();
    assert!(text.starts_with("Approval needed: "), "{text}");
    let note = shown["note"].as_str().unwrap();
    assert!(note.contains("nothing was sent"), "{note}");
    let plain = page.web("POST", preview, json!({})).await.json();
    assert_eq!(plain["to"], Value::Null, "{plain}");
    assert!(!plain["html"].as_str().unwrap().contains("<at "), "{plain}");
    assert!(!page.asked_work_iq());

    let sent = page.web("POST", APPROVAL_MESSAGES_TEST, values).await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let sent = sent.json();
    assert_eq!(sent["result"], "sent", "{sent}");
    assert_eq!(sent["to"], "ada@contoso.example", "{sent}");
    let writes = page.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0]["tool"], "do_action");
    let arguments = &writes[0]["arguments"];
    assert_eq!(arguments["actionUrl"], "/me/sendMail", "{arguments}");
    let mail = &arguments["jsonBody"]["message"];
    assert_eq!(
        mail["toRecipients"],
        json!([{ "emailAddress": { "address": "ada@contoso.example" } }])
    );
    for others in ["ccRecipients", "bccRecipients"] {
        assert!(mail[others].is_null(), "{mail}");
    }
    assert_eq!(
        mail["subject"],
        format!("Proofkin test: approval message for {WEB}")
    );
    let html = mail["body"]["content"].as_str().unwrap();
    for part in [
        "This is a test, sent only to you.",
        "Payments/Releases",
        "<b>@Releases</b>",
    ] {
        assert!(html.contains(part), "{part}: {html}");
    }
    let audited: Vec<(String, String)> = read(&page.owner.dir.join(FILE))
        .unwrap()
        .into_iter()
        .map(|entry| (entry.purpose, entry.tool))
        .collect();
    let expected = ("approval-message".to_owned(), "do_action".to_owned());
    assert_eq!(audited, [expected]);
    assert_eq!(page.saved(), [None, None]);
    page.agent.shutdown().await;
}

/// The test message says when Work IQ refused it, when no answer says whether it was sent, and
/// when the profile's Work IQ budget is used up, which sends nothing; it is never sent again.
#[tokio::test]
async fn a_test_of_messages_to_code_owners_says_how_it_ended_and_is_never_sent_again() {
    use proofkin::profile::WorkIqBudget;

    let page = ApprovalMessagesPage::new().await;
    let set = json!({ "channel": teams_channel("Payments", "General") });
    let set = page.set(set).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let test = || async {
        let ended = page.web("POST", APPROVAL_MESSAGES_TEST, json!({})).await;
        assert_eq!(ended.status, 200, "{}", ended.body);
        let ended = ended.json();
        let line = ended["line"].as_str().unwrap().to_owned();
        (ended["result"].as_str().unwrap().to_owned(), line)
    };
    page.mark("refuse");
    let (result, line) = test().await;
    assert_eq!(result, "refused", "{line}");
    assert!(
        line.starts_with("Refused, so nothing was sent: ") && line.contains("Work IQ"),
        "{line}"
    );
    assert_eq!(page.writes().len(), 1);

    // An answer that doesn't say it was sent, and none at all.
    for (at, unclear) in ["unclear", "no-answer"].into_iter().enumerate() {
        page.mark(unclear);
        let (result, line) = test().await;
        assert_eq!(result, "no-answer", "{unclear}: {line}");
        assert!(line.contains("may or may not have been sent"), "{line}");
        assert!(
            line.contains("Look in the inbox of ada@contoso.example"),
            "{line}"
        );
        assert_eq!(page.writes().len(), at + 2, "{unclear}: it was sent again");
    }

    let mut owner = page.owner.clone();
    owner.config.workiq_budget = Some(WorkIqBudget {
        calls_per_day: Some(2),
        ..WorkIqBudget::default()
    });
    owner.save().unwrap();
    let (result, line) = test().await;
    assert_eq!(result, "not-sent", "{line}");
    assert!(line.contains("budget"), "{line}");
    assert_eq!(page.writes().len(), 3);
    page.agent.shutdown().await;
}

/// How a `proofkin repo notify` ended.
struct NotifyOut {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl NotifyOut {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("{e}: {} {}", self.stdout, self.stderr))
    }

    fn ok(self) -> Self {
        assert_eq!(self.code, Some(0), "{} {}", self.stdout, self.stderr);
        self
    }

    /// Checks that it was refused for `why`, saying nothing on stdout.
    fn refused(self, why: &str) {
        assert_eq!(self.code, Some(1), "{} {}", self.stdout, self.stderr);
        assert_eq!(self.stdout, "");
        assert!(self.stderr.contains(why), "{why}: {}", self.stderr);
    }
}

/// Runs `proofkin repo notify` for `profile` in `home` without a terminal, marked as a model's
/// (`model`) or not.
async fn repo_notify(
    home: &std::path::Path,
    profile: &str,
    model: bool,
    args: &[&str],
) -> NotifyOut {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
    // The checks that run these tests set it.
    command.env_remove(proofkin::profile::MODEL_SHELL_VAR);
    if model {
        command.env(proofkin::profile::MODEL_SHELL_VAR, "1");
    }
    let out = command
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .args(["repo", "notify"])
        .args(args)
        .args(["--profile", profile])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    NotifyOut {
        code: out.status.code(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

/// `proofkin repo notify` (#4783) shows each value with where it comes from and what limits it,
/// and its JSON is the web UI's API's. It exits with 1 while messages are on but can't be sent.
/// Without a terminal it turns them off, but neither turns them on nor changes a value, so that
/// a check, a hook or an MCP server can't.
#[tokio::test]
async fn repo_notify_shows_the_apis_values_and_without_a_terminal_only_turns_messages_off() {
    let page = ApprovalMessagesPage::new().await;
    let run = async |args: &[&str]| repo_notify(page.home.path(), "owner", false, args).await;
    let listed = async || {
        let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
        listed.json()["repos"][0].clone()
    };

    let shown = run(&["--repo", "web"]).await.ok().stdout;
    let origins = listed().await["origins"].clone();
    let origin = |name: &str| origins[name]["shown"].as_str().unwrap().to_owned();
    for line in [
        format!("{WEB}: Off: nothing is sent"),
        format!("  on: off ({})", origin("on")),
        format!("  channel: none ({})", origin("channel")),
        format!("  mention-channel: off ({})", origin("mention_channel")),
        "  connected on: owner".to_owned(),
    ] {
        assert!(shown.lines().any(|l| l == line), "{line}: {shown}");
    }

    let refused = async || {
        let before = page.saved();
        for args in [
            &["on", "--repo", "web", "--channel", "Payments/Releases"][..],
            &["set", "--repo", "web", "--channel", "Payments/Releases"],
            &["set", "--repo", "web", "--mention-channel", "on"],
            &["reset", "channel", "--repo", "web"],
        ] {
            run(args).await.refused("there is no terminal");
        }
        assert_eq!(page.saved(), before);
    };
    refused().await;
    assert!(!page.asked_work_iq());

    // Turned on in a page of the owner's.
    let on = json!({ "on": true, "channel": teams_channel("Payments", "General") });
    let on = page.set(on).await;
    assert_eq!(on.status, 200, "{}", on.body);
    let show = ["--repo", WEB, "--json"];
    assert_eq!(run(&show).await.ok().json(), listed().await);
    refused().await;
    run(&["off", "--repo", "acme/other"])
        .await
        .refused("“acme/other”: it isn't connected");

    page.sign_out();
    let stopped = run(&["--repo", "web"]).await;
    assert_eq!(stopped.code, Some(1), "{}", stopped.stderr);
    let first = stopped.stdout.lines().next().unwrap();
    assert!(
        first.contains("On, but nothing is sent: ") && first.contains("not signed in"),
        "{first}"
    );
    let off = run(&["off", "--repo", "web", "--json"]).await.ok().json();
    assert_eq!(off["channel_shown"], "Payments/General", "{off}");
    let after = listed().await;
    assert_eq!((&off["on"], &after["on"]), (&json!(false), &json!(false)));

    let setting = format!("approval_messages.{WEB}.on");
    let path = format!("/api/settings/history?setting={setting}");
    let history = page.call("GET", &path, Value::Null).await.json();
    let last = &history["settings"][0]["changes"][0];
    assert_eq!(last["via"], "cli", "{history}");
    assert!(page.writes().is_empty(), "{:?}", page.writes());
    page.agent.shutdown().await;
}

/// `proofkin repo notify` (#4783) only shows the settings in a model's step: on, set, off,
/// reset and test are refused there and for a digital worker. Nothing is saved, and Work IQ
/// isn't asked.
#[tokio::test]
async fn repo_notify_changes_and_tests_nothing_for_a_model_or_a_digital_worker() {
    let page = ApprovalMessagesPage::new().await;
    let home = page.home.path();
    let mut worker = Profile::open_in(&home.join("profiles"), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let on = ["on", "--repo", WEB, "--channel", "Payments/General"];
    for args in [
        &on[..],
        &["set", "--repo", WEB, "--channel", "Payments/General"],
        &["off", "--repo", WEB],
        &["reset", "on", "--repo", WEB],
        &["test", "--repo", WEB, "--channel", "Payments/General"],
    ] {
        repo_notify(home, "owner", true, args)
            .await
            .refused("a model's step can't change messages to code owners");
        repo_notify(home, "helper", false, args)
            .await
            .refused("is a digital worker of 'owner'");
    }
    let shown = repo_notify(home, "owner", true, &["--repo", WEB])
        .await
        .ok();
    assert!(shown.stdout.contains("Off: nothing is sent"));
    assert_eq!(page.saved(), [None, None]);
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

/// `proofkin repo notify ask` (#4783) shows what the running web UI's API answers, also in a
/// model's step, and exits with 1 when no pull request is ready. With `--send` it is refused in
/// a model's step, for a digital worker and without a terminal, before anything is read.
#[tokio::test]
async fn repo_notify_ask_shows_the_apis_answer_and_sends_only_for_the_owner_at_a_terminal() {
    let page = ApprovalMessagesPage::new().await;
    let home = page.home.path();
    let mut worker = Profile::open_in(&home.join("profiles"), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let pull = "https://github.com/acme/web/pull/7";
    let send = ["ask", pull, "--send"];
    repo_notify(home, "owner", true, &send)
        .await
        .refused("a model's step can't change messages to code owners");
    repo_notify(home, "helper", false, &send)
        .await
        .refused("is a digital worker of 'owner'");
    repo_notify(home, "owner", false, &send)
        .await
        .refused("nothing was sent: there is no terminal");
    assert!(!page.asked_work_iq());
    repo_notify(home, "helper", false, &["ask", pull])
        .await
        .refused("is a digital worker of 'owner'");
    repo_notify(home, "owner", false, &["ask", pull])
        .await
        .refused("no Teams channel is set");

    let general = json!({ "channel": teams_channel("Payments", "General") });
    let set = page.set(general).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let body = json!({ "links": [pull] });
    let answer = page.call("POST", APPROVAL_MESSAGES_ASK, body).await.json();
    let why = answer["not_ready"][0]["why"].as_str().unwrap();
    for model in [false, true] {
        let shown = repo_notify(home, "owner", model, &["ask", pull, "--json"]).await;
        assert_eq!(shown.code, Some(1), "{}", shown.stderr);
        assert_eq!(shown.json(), answer);
    }
    let shown = repo_notify(home, "owner", false, &["ask", pull]).await;
    assert_eq!(shown.code, Some(1), "{}", shown.stderr);
    let line = format!("  #7 ({pull}): {why}");
    assert!(shown.stdout.lines().any(|l| l == line), "{}", shown.stdout);
    assert!(
        shown.stdout.contains("Nothing was sent: there is no pull"),
        "{}",
        shown.stdout
    );
    assert!(page.writes().is_empty());
    page.agent.shutdown().await;
}

/// `proofkin repo notify test` (#4783) sends nothing without a channel. With one, which it
/// doesn't save, it sends one mail, to the owner alone, and exits with 1 when Work IQ refuses.
#[tokio::test]
async fn repo_notify_test_mails_the_owner_alone_and_saves_nothing() {
    let page = ApprovalMessagesPage::new().await;
    let home = page.home.path();
    repo_notify(home, "owner", false, &["test", "--repo", "web"])
        .await
        .refused("no Teams channel is set");
    assert!(!page.asked_work_iq());
    let test = [
        "test",
        "--repo",
        "web",
        "--channel",
        "Payments/General",
        "--json",
    ];
    let sent = repo_notify(home, "owner", false, &test).await.ok().json();
    assert_eq!(sent["result"], "sent", "{sent}");
    let writes = page.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    let arguments = &writes[0]["arguments"];
    assert_eq!(arguments["actionUrl"], "/me/sendMail", "{arguments}");
    assert_eq!(
        arguments["jsonBody"]["message"]["toRecipients"],
        json!([{ "emailAddress": { "address": "ada@contoso.example" } }])
    );
    page.mark("refuse");
    let refused = repo_notify(home, "owner", false, &test).await;
    assert_eq!(refused.code, Some(1), "{}", refused.stderr);
    assert_eq!(refused.json()["result"], "refused");
    assert_eq!(page.saved(), [None, None]);
    page.agent.shutdown().await;
}

/// `proofkin repo notify` (#4783) sets a repository that only a connected peer has a folder of,
/// which it learns from the running web UI. Without one, it says that it can't know.
#[tokio::test]
async fn repo_notify_knows_a_connected_peers_repository_from_the_running_web_ui() {
    use proofkin::github::{Repo, RepoStore};

    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let bob_profile = Profile::open_in(&profiles, "bob").unwrap();
    let folder = home.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    let ((), shares) = bob_profile
        .update_shares(|shares| shares.add("docs", &folder, Access::Full).map(|_| ()))
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "docs".into(),
            path: shares.get("docs").unwrap().path.clone(),
            slug: "acme/docs".into(),
            host: "github.com".into(),
            branch: "main".into(),
        }],
    }
    .save(&bob_profile.repos_path())
    .unwrap();
    let local = |name: &str| {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let (mut owner, mut bob) = (local("owner"), local("bob"));
    let mut grant = signoff_peer("owner", owner.secret_key.public());
    grant.can_delegate = true;
    grant.access = Access::Full;
    grant.shares = vec!["docs".into()];
    bob.trust.allow(grant);
    bob.shares = shares;
    bob.repos_path = Some(bob_profile.repos_path());
    bob.executor = Some(Arc::new(Echo));
    let (bob, _events) = Agent::bind(bob).await.unwrap();
    let profile = Profile::open_in(&profiles, "owner").unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(signoff_peer("bob", bob.id()));
            Ok(())
        })
        .unwrap();
    owner.trust.allow(signoff_peer("bob", bob.id()));
    let (owner, events) = Agent::bind(owner).await.unwrap();
    owner.connect(bob.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while owner.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("bob connected");
    let info = UiInfo {
        workspace: profile.dir.clone(),
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let bind = "127.0.0.1:0".parse().unwrap();
    ui::start(owner.clone(), events, info, None, bind)
        .await
        .unwrap();

    let show = ["--repo", "acme/docs"];
    let shown = repo_notify(home.path(), "owner", false, &show).await.ok();
    assert!(
        shown.stdout.contains("  connected on: bob\n"),
        "{}",
        shown.stdout
    );
    assert_eq!(shown.stderr, "");
    let off = ["off", "--repo", "acme/docs", "--json"];
    let off = repo_notify(home.path(), "owner", false, &off).await.ok();
    let on = off.json()["origins"]["on"].clone();
    assert_eq!(on["shown"], "Set for this repository", "{on}");
    let settings = proofkin::approval_messages::settings::ApprovalMessages::path(&profile);
    std::fs::remove_file(settings).unwrap();

    std::fs::remove_file(profile.ui_link_path()).unwrap();
    let unknown = repo_notify(home.path(), "owner", false, &show).await;
    assert!(
        unknown
            .stderr
            .contains("'owner' isn't running with --ui, so which repositories its peers have"),
        "{}",
        unknown.stderr
    );
    unknown.refused("these are offline and may have one: bob");
    owner.shutdown().await;
    bob.shutdown().await;
}

/// The account's teams, and a team's channels, are listed by name and ID to choose from.
#[tokio::test]
async fn the_accounts_teams_and_channels_are_listed_for_messages_to_code_owners() {
    let page = ApprovalMessagesPage::new().await;
    let teams = "/api/approval-messages/teams";
    let listed = page.call("GET", teams, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let payments = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    assert_eq!(
        listed.json(),
        json!({
            "teams": [
                { "id": payments, "name": "Payments" },
                { "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", "name": "Platform" },
            ],
            "more": false,
        })
    );
    let path = format!("{teams}/{payments}/channels");
    let channels = page.call("GET", &path, Value::Null).await;
    assert_eq!(channels.status, 200, "{}", channels.body);
    assert_eq!(
        channels.json(),
        json!({
            "channels": [
                { "id": "19:paygeneral@thread.tacv2", "name": "General" },
                { "id": "19:releases0a1b2c@thread.tacv2", "name": "Releases" },
            ],
            "more": false,
        })
    );
    let wrong = format!("{teams}/not.a.team/channels");
    let wrong = page.call("GET", &wrong, Value::Null).await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    page.sign_out();
    let signed_out = page.call("GET", teams, Value::Null).await;
    assert_eq!(signed_out.status, 400, "{}", signed_out.body);
    assert!(
        signed_out.body.contains("Work IQ is not signed in"),
        "{}",
        signed_out.body
    );
    page.agent.shutdown().await;
}

/// Runs one part of tests/approval_messages.test.cjs (#4783) in node: Settings' Ask code owners
/// for approval, and the Work IQ card's Check a channel….
fn approval_messages_case(part: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/approval_messages.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(part)
        .output()
        .expect("node must be installed to run the approval messages' Settings tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {part}"));
}

/// Issue #4783: each repository's row shows its state, where each value comes from and what
/// limits it, with names from Teams as text; the card says that it loads, that a read failed
/// (keeping its rows, with Try again), that there is no repository, and why nothing can change
/// here; Turn off and each value's own Reset apply at once, and a refusal shows in the row.
#[test]
fn approval_messages_rows_show_their_state_origins_and_limits_and_reset_at_once() {
    approval_messages_case("rows");
}

/// Issue #4783: the dialog takes the channel from the owner's teams or as typed, drops a list or
/// a preview that a later one overtook, shows the preview as text, and its one Save sends only
/// what changed, keeping what was typed when it is refused.
#[test]
fn approval_messages_dialog_saves_only_what_changed_and_keeps_what_was_refused() {
    approval_messages_case("dialog");
}

/// Issue #4783: what makes the messages reach more (turning them on, another channel, mentioning
/// the whole one) asks first, in the agent's words, which warn that people outside the
/// organization can read the channel. It opens on Cancel, and only exactly what was agreed to is
/// saved; turning either off doesn't ask.
#[test]
fn approval_messages_ask_in_the_agents_words_before_they_reach_more() {
    approval_messages_case("confirms");
}

/// Issue #4783: a repository's row shows its own last change with History…, and Restore previous
/// value there asks as Save does, then draws the row again.
#[test]
fn approval_messages_history_restores_only_what_the_owner_agreed_to() {
    approval_messages_case("history");
}

/// Issue #4783: a change made in another page, by a restore or by the CLI shows in an open
/// Settings page: its rows and its history are read again, only while Settings uses them.
#[test]
fn approval_messages_follow_a_change_made_elsewhere_while_settings_shows() {
    approval_messages_case("live");
}

/// Issue #4783: Send a test to me sends what is typed, saves nothing, and says what came of it:
/// sent, refused, or not known.
#[test]
fn approval_messages_test_to_me_sends_what_is_typed_and_saves_nothing() {
    approval_messages_case("test-message");
}

/// Issue #4783: the Work IQ card's Check a channel… shows where, as whom and what it will post,
/// posts it once and only when Post is pressed, and says what Work IQ answered.
#[test]
fn the_workiq_card_checks_a_channel_only_after_showing_what_it_posts() {
    approval_messages_case("channel-check");
}

/// Issue #4783: a pull request step's card says in one line what became of the message for its
/// approval, with names and reasons as text and only https links, and nothing while messages are
/// off. It is read again when the step reports something else, a message is sent or its time
/// comes, and no more once the step ended. Not this one asks first, on Cancel, and shows a
/// refusal; a read that an answer overtook changes nothing.
#[test]
fn approval_messages_card_says_what_became_of_a_pull_requests_message() {
    approval_messages_case("card");
}

/// Issue #4783: Ask for approval… in Settings looks the links up and shows, as text, what isn't
/// ready and why, what asked before, whom it asks and the exact message, and sends nothing by
/// that. A refusal keeps the links, an answer for links changed since is dropped, and who can't
/// change the messages here isn't offered it.
#[test]
fn ask_for_approval_shows_the_message_and_what_isnt_ready_and_sends_nothing() {
    approval_messages_case("ask");
}

/// Issue #4783: only Send sends the message shown, once. One that changed shows again instead,
/// with the focus away from Send; and sent, can't send, may have been sent, no answer, a refusal
/// and an answer after the dialog closed are each said, with no second send where it is unsure.
#[test]
fn ask_for_approval_sends_once_what_was_shown_and_says_how_it_ended() {
    approval_messages_case("ask-ends");
}

/// Issue #4783: the card of the boss's own pull request step that isn't done has Ask for
/// approval… in its More… menu. It looks that pull request up, sends nothing, and gives the
/// focus back to the menu's button.
#[test]
fn a_pull_request_steps_card_asks_for_its_approval_from_its_menu() {
    approval_messages_case("ask-menu");
}

#[tokio::test]
async fn only_the_owner_at_this_machine_can_stop_reminders_or_read_or_change_code_owners() {
    let page = ApprovalMessagesPage::new().await;
    let owners = [
        (
            "POST",
            APPROVAL_MESSAGES_DONT_REMIND,
            json!({ "repo": WEB, "number": 7 }),
        ),
        ("GET", APPROVAL_PEOPLE, Value::Null),
        (
            "PUT",
            APPROVAL_PEOPLE,
            json!({ "host": "github.com", "login": "alice", "name": "Ana" }),
        ),
        (
            "DELETE",
            "/api/approval-messages/people?host=github.com&login=alice",
            Value::Null,
        ),
    ];
    let token = Some(page.token.as_str());
    for (method, path, body) in &owners {
        let anonymous = call_ui(page.port, None, method, path, body.clone()).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
        let body = (!body.is_null()).then(|| body.to_string());
        let host = "tunnel.example";
        let away = request(page.port, method, path, host, token, body.as_deref()).await;
        assert_eq!(away.status, 403, "{method} {path}: {}", away.body);
        let error = away.json()["error"].as_str().unwrap().to_owned();
        assert!(
            error.starts_with("Only the owner at this machine"),
            "{error}"
        );
    }
    let profiles = page.home.path().join("profiles");
    let mut worker = Profile::open_in(&profiles, "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let (agent, port, token) = ui_of(&profiles, "helper").await;
    for (method, path, body) in owners {
        let refused = call_ui(port, Some(&token), method, path, body).await;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
        assert!(refused.body.contains("digital worker"), "{}", refused.body);
    }
    agent.shutdown().await;

    assert_eq!(page.saved(), [None, None]);
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

/// #4783: who a code owner is is saved only with exactly what the owner confirmed, heard by open
/// pages and never restored from the history, and a removal leaves no address in the answers.
#[tokio::test]
async fn a_code_owner_is_saved_once_confirmed_and_removed_with_their_address() {
    let page = ApprovalMessagesPage::new().await;
    let mut events = ui_events(page.port, "/api/events", &page.token).await;
    let mut body = json!({ "host": "github.com", "login": "alice", "name": "Ana Silva",
        "address": "ana@contoso.example" });
    for agreed in [json!([]), json!(["something else"])] {
        body["agreed"] = agreed;
        let asked = page.call("PUT", APPROVAL_PEOPLE, body.clone()).await;
        assert_eq!(asked.status, 409, "{}", asked.body);
        body["agreed"] = asked.json()["agree"].clone();
    }
    assert_eq!(page.saved(), [None, None]);
    let outside = json!({ "host": "github.com", "login": "gil", "name": "Gil Park",
        "address": "gil@fabrikam.example" });
    let outside = page.call("PUT", APPROVAL_PEOPLE, outside).await;
    assert_eq!(outside.status, 400, "{}", outside.body);
    assert_eq!(outside.json()["field"], "address", "{}", outside.body);

    let saved = page.call("PUT", APPROVAL_PEOPLE, body).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let changed = event_where(&mut events, |event| event["type"] == "approval-messages");
    assert!(tokio::time::timeout(wait(), changed).await.is_ok());
    let listed = page.call("GET", APPROVAL_PEOPLE, Value::Null).await.json();
    assert_eq!(listed["people"], json!([saved.json()]), "{listed}");
    assert_eq!(listed["people"][0]["mentioned"], true, "{listed}");
    assert_eq!(listed["can_change"], true, "{listed}");

    let setting = "approval_people.github.com/alice";
    let path = format!("/api/settings/history?setting={setting}");
    let history = async || page.call("GET", &path, Value::Null).await;
    let change = history().await.json()["settings"][0]["changes"][0]["id"].clone();
    let restore = json!({ "setting": setting, "change": change });
    let restored = page
        .call("POST", "/api/settings/history/restore", restore)
        .await;
    assert_eq!(restored.status, 409, "{}", restored.body);

    // A page opened through another address gets the other settings' history alone.
    let on = json!({ "on": true, "channel": teams_channel("Payments", "General") });
    assert_eq!(page.set(on).await.status, 200);
    const HISTORY: &str = "/api/settings/history";
    let here = page.call("GET", HISTORY, Value::Null).await;
    assert!(here.body.contains("ana@contoso.example"), "{}", here.body);
    let token = Some(page.token.as_str());
    for (asked, others) in [(HISTORY, true), (path.as_str(), false)] {
        let away = request(page.port, "GET", asked, "tunnel.example", token, None).await;
        assert_eq!(away.status, 200, "{asked}: {}", away.body);
        for kept in ["contoso.example", "approval_people."] {
            assert!(!away.body.contains(kept), "{asked}: {}", away.body);
        }
        let messages = away.body.contains("approval_messages.");
        assert_eq!(messages, others, "{asked}: {}", away.body);
    }

    let path = format!("{APPROVAL_PEOPLE}?host=github.com&login=alice");
    let removed = page.call("DELETE", &path, Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let left = page.call("GET", APPROVAL_PEOPLE, Value::Null).await;
    assert_eq!(left.json()["people"], json!([]));
    for answer in [removed, left, history().await] {
        assert!(!answer.body.contains("contoso.example"), "{}", answer.body);
    }
    assert!(page.writes().is_empty(), "{:?}", page.writes());
    page.agent.shutdown().await;
}

#[tokio::test]
async fn turning_on_messages_to_code_owners_requires_a_teams_channel_or_mail() {
    let page = ApprovalMessagesPage::new().await;
    let set = page.set(json!({ "mention_channel": true })).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let before = page.saved();
    assert!(before.iter().all(Option::is_some), "{before:?}");

    let values = json!({ "on": true, "mention_channel": false });
    let (why, field) = page.refused("PUT", APPROVAL_MESSAGES, values).await;
    let expected = "messages to code owners need a Teams channel or mail while they are on";
    assert!(why.contains(expected), "{why}");
    assert_eq!(field, json!("channel"));
    assert_eq!(page.saved(), before);
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

#[tokio::test]
async fn repo_notify_shows_reminders_but_cannot_change_them_or_people_without_a_terminal() {
    let page = ApprovalMessagesPage::new().await;
    let run = async |args: &[&str]| repo_notify(page.home.path(), "owner", false, args).await;
    let shown = run(&["--repo", "web"]).await.ok().stdout;
    let listed = page.call("GET", APPROVAL_MESSAGES, Value::Null).await;
    let origins = &listed.json()["repos"][0]["origins"];
    let origin = |name: &str| origins[name]["shown"].as_str().unwrap();
    for line in [
        format!("  remind: off ({})", origin("remind")),
        format!(
            "  working-hours: mon-fri 09:00-17:00, in the boss's time zone ({})",
            origin("working_hours")
        ),
    ] {
        assert!(shown.lines().any(|l| l == line), "{line}: {shown}");
    }

    let refused = async || {
        let before = page.saved();
        for args in [
            &["set", "--repo", "web", "--remind", "8h"][..],
            &["people", "set", "alice", "--name", "Ana"],
            &["people", "remove", "alice"],
        ] {
            run(args).await.refused("there is no terminal");
        }
        assert_eq!(page.saved(), before);
    };
    refused().await;
    assert!(!page.asked_work_iq());

    // Turned on in a page of the owner's.
    let on = json!({ "on": true, "channel": teams_channel("Payments", "General") });
    let on = page.set(on).await;
    assert_eq!(on.status, 200, "{}", on.body);
    refused().await;
    assert!(page.writes().is_empty(), "{:?}", page.writes());
    page.agent.shutdown().await;
}

/// Even listing people shows addresses, so it is refused along with changes.
#[tokio::test]
async fn repo_notify_people_refuses_a_models_step_and_a_digital_worker() {
    let page = ApprovalMessagesPage::new().await;
    let home = page.home.path();
    let mut worker = Profile::open_in(&home.join("profiles"), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    for args in [
        &["people", "list"][..],
        &["people", "set", "alice", "--name", "Ana"],
        &["people", "remove", "alice"],
    ] {
        repo_notify(home, "owner", true, args)
            .await
            .refused("a model's step can't change messages to code owners");
        repo_notify(home, "helper", false, args)
            .await
            .refused("is a digital worker of 'owner'");
    }
    assert_eq!(page.saved(), [None, None]);
    assert!(!page.asked_work_iq());
    page.agent.shutdown().await;
}

/// Issue #4783: a repository's row says whether its messages go by mail, with its own Reset. In
/// the dialog mail is off at first, is enough without a channel, and asks before it is saved on.
/// Ask for approval… shows who gets the mail and who doesn't, its subject and its text, as text.
#[test]
fn approval_mail_is_off_at_first_and_ask_for_approval_shows_it_before_it_is_sent() {
    approval_messages_case("mail");
}

/// Issue #4783: a step's card says what became of the mail beside the channel's message, each in
/// a line of its own, with one Not this one while either waits.
#[test]
fn a_steps_card_says_what_became_of_the_mail_beside_the_channels_message() {
    approval_messages_case("mail-card");
}

/// Issue #4783: a repository's row says after how many working hours it reminds and within which,
/// each with its own Reset. In the dialog the reminder is off at first, each wrong field says what
/// it needs, a time zone the agent doesn't know is refused at its field, and only what changed is
/// saved.
#[test]
fn approval_reminders_are_off_at_first_and_their_hours_are_checked_before_they_are_saved() {
    approval_messages_case("reminder");
}

/// Issue #4783: the dialog says how far the people in CODEOWNERS are confirmed, and Confirm people…
/// lists them as text, asks in the agent's words before it saves whose login one is, and asks
/// before it removes one. Each asks on Cancel, and a refusal keeps what was typed.
#[test]
fn code_owners_are_confirmed_and_removed_only_after_the_owner_is_asked() {
    approval_messages_case("people");
}

/// Issue #4783: under a sent message a step's card says when its reminder is due, by the way the
/// message went, or what became of it. One Don't remind stops both, asks first, and stops nothing
/// that was sent while it asked.
#[test]
fn a_steps_card_says_when_its_reminder_is_due_and_dont_remind_asks_first() {
    approval_messages_case("reminder-card");
}
