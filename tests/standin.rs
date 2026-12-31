//! `proofkin standin`: the stand-in's configuration in the profile's `standin.json`, the
//! commands that change it and show it, and `standin ask`, which tries a question on the
//! answer rules and then the model, run as the binary against a profiles home of their own.
//! Except for a fake bridge, the profiles here are signed in to no provider: a question
//! the rules leave to the model takes a message, saying why. Teams replies need a stand-in
//! agent release, so nothing answers in Teams here; the questions in the stand-in's log, for
//! `log`, `queue` and `retention`, are logged here as the stand-in logs those from Teams and
//! peers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use proofkin::mcp::McpServer;
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

/// `proofkin standin <args> --profile alice` with the profiles in `home`.
fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .arg("standin")
        .args(args)
        .args(["--profile", "alice"])
        .output()
        .unwrap()
}

/// `proofkin standin <args> --profile alice`, which must succeed: what it prints.
fn standin(home: &Path, args: &[&str]) -> String {
    let out = run(home, args);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "standin {args:?} failed: {stderr}");
    String::from_utf8(out.stdout).unwrap()
}

/// `proofkin standin <args> --profile alice`, which must fail: its error.
fn refused(home: &Path, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(!out.status.success(), "standin {args:?} succeeded");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn profile_dir(home: &Path) -> PathBuf {
    home.join("profiles").join("alice")
}

/// alice's `standin.json`.
fn config(home: &Path) -> Value {
    let text = std::fs::read_to_string(profile_dir(home).join("standin.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Signs alice in to Work IQ as `display_name` (no token is needed here).
fn signed_in_as(home: &Path, display_name: &str) {
    let dir = profile_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    let profile = json!({"workiq": {
        "connection": {"kind": "hosted", "tenant": "contoso.onmicrosoft.com", "client_id": "app"},
        "upn": "alice@contoso.com",
        "display_name": display_name,
        "tenant_id": "tenant",
        "added": 0
    }});
    std::fs::write(dir.join("profile.json"), profile.to_string()).unwrap();
}

/// The start of a line of `show`: a field and the start of its value.
fn row(field: &str, value: &str) -> String {
    format!("\n  {field:<11} {value}")
}

/// Gives alice what topics answer from: the knowledge base topics payments-release,
/// onboarding and team-practices, the skill release-notes, and the shared folder app, whose
/// MCP servers are team-wiki (with all of its tools), tickets (with only get_ticket and
/// search_tickets) and workiq.
fn with_topics_to_offer(home: &Path) {
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    let kb = profile.knowledge();
    for name in ["payments-release", "onboarding", "team-practices"] {
        let text = format!("What the team knows about {name}.");
        kb.write(name, &text, "").unwrap();
    }
    let notes = "---\ndescription: Write release notes\n---\nKeep them short.\n";
    profile.skills().add("release-notes", notes).unwrap();
    let folder = home.join("app");
    std::fs::create_dir_all(&folder).unwrap();
    profile
        .update_shares(|shares| {
            shares.add("app", &folder, proofkin::Access::ReadOnly)?;
            let wiki = McpServer::remote("https://wiki.contoso.com/mcp", false);
            shares.add_mcp("app", "team-wiki", wiki)?;
            let mut tickets = McpServer::local("tickets-mcp", Vec::new());
            tickets.tools = vec!["get_ticket".into(), "search_tickets".into()];
            shares.add_mcp("app", "tickets", tickets)?;
            shares.add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
        })
        .unwrap();
}

/// The arguments of `proofkin standin` that add the topic `name`: `topic add <name> --about
/// <about>`, then `more`.
fn topic_add<'a>(name: &'a str, about: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["topic", "add", name, "--about", about];
    args.extend_from_slice(more);
    args
}

/// Writes alice's knowledge base topic `name` as Microsoft 365 content marked with `labels`,
/// as an import from Work IQ marks it (`unknown`: content without label information); without
/// labels, as content without a label.
fn marked(home: &Path, name: &str, labels: &[&str]) {
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    let labels: Vec<String> = labels.iter().map(|&label| label.to_owned()).collect();
    let text = format!("What Microsoft 365 says about {name}.");
    let text = proofkin::knowledge::with_mark(&text, &labels);
    profile.knowledge().write(name, &text, "").unwrap();
}

/// Why `text` says, right after `before`, that alice's knowledge base topic `knowledge`
/// couldn't be read: what comes between "the knowledge base topic '<knowledge>' couldn't be
/// read (" and "), so it counts as holding content the stand-in's askers may not get", which
/// must be there, on one line and not empty. The reason comes from the operating system, so
/// tests don't spell it out.
fn why_unreadable<'a>(text: &'a str, before: &str, knowledge: &str) -> &'a str {
    let start = format!("{before}the knowledge base topic '{knowledge}' couldn't be read (");
    let end = "), so it counts as holding content the stand-in's askers may not get";
    let (_, rest) = text
        .split_once(start.as_str())
        .unwrap_or_else(|| panic!("no {start:?} in {text}"));
    let (why, _) = rest
        .split_once(end)
        .unwrap_or_else(|| panic!("no {end:?} after {start:?} in {text}"));
    assert!(!why.is_empty() && !why.contains('\n'), "{text}");
    why
}

/// Signs alice in to Work IQ as Alice Smith (alice@contoso.com, of contoso.com) and gives her
/// stand-in the topic payments-release, which answers from her knowledge base topic of that
/// name, and Megan Bowen as its escalation contact. The stand-in stays off, with away auto.
fn ready_to_ask(home: &Path) {
    signed_in_as(home, "Alice Smith");
    with_topics_to_offer(home);
    let knowledge = ["--knowledge", "payments-release"];
    let about = "The payments release";
    standin(home, &topic_add("payments-release", about, &knowledge));
    standin(home, &["escalation", "Megan Bowen"]);
}

/// `proofkin standin ask --as <asker> <question>`, then `more`, which must succeed: what it
/// prints.
fn ask(home: &Path, asker: &str, question: &str, more: &[&str]) -> String {
    let mut args = vec!["ask", "--as", asker, question];
    args.extend_from_slice(more);
    standin(home, &args)
}

/// What `proofkin standin ask` prints for a question to alice's stand-in: that it was judged
/// as if the stand-in were on and alice away, then a row each for who asked, the question, the
/// decision and its rule, why, what the writing step did with a reply (see [`written`]), and
/// the reply the asker would get.
fn trial(asker: &str, question: &str, decision: &str, reason: &str, reply: &str) -> String {
    let written = written(reply);
    format!(
        "profile 'alice': judged as if the stand-in were on and you away: nothing is kept, and \
         it counts toward no limit\n  asker     {asker}\n  question  {question:?}\n  decision  \
         {decision}\n  reason    {reason}\n{written}  reply     {reply}\n"
    )
}

/// What `proofkin standin ask` prints, as [`trial`] does, for a question the rules left to
/// the model: a row of reasons, one a line, the rules' first, in place of the reason.
fn trial_with_reasons(
    asker: &str,
    question: &str,
    decision: &str,
    reasons: &[&str],
    reply: &str,
) -> String {
    let reasons = reasons.join("\n            ");
    let written = written(reply);
    format!(
        "profile 'alice': judged as if the stand-in were on and you away: nothing is kept, and \
         it counts toward no limit\n  asker     {asker}\n  question  {question:?}\n  decision  \
         {decision}\n  reasons   {reasons}\n{written}  reply     {reply}\n"
    )
}

/// The `written` row `proofkin standin ask` prints before `reply`, a reply the asker would
/// get: with alice's profile signed in to no provider, the writing step has no model, so the
/// template reply goes (see [`NOT_WRITTEN`]). None without a reply.
fn written(reply: &str) -> String {
    if reply.starts_with("none") {
        return String::new();
    }
    format!("  written   the template reply goes instead: {NOT_WRITTEN}\n")
}

/// Why a question the rules leave to the model takes a message when alice's profile is
/// signed in to no provider.
const NO_MODEL: &str = "no model: the profile isn't signed in to a provider: proofkin auth login \
                        copilot --profile alice";

/// Why the writing step leaves each reply's template when alice's profile is signed in to no
/// provider.
const NOT_WRITTEN: &str = "the writing step: no model: the profile isn't signed in to a \
                           provider: proofkin auth login copilot --profile alice";

/// Every file and folder under `dir`, each file with what it holds.
fn files(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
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

/// A day, in seconds.
const DAY: u64 = 86_400;

/// Logs the question `text` from `asker` ("Name <email>"), asked in the chat
/// 19:chat@thread.v2 `age` seconds ago, in alice's stand-in log, as the stand-in logs the
/// questions it gets from Teams and from peers: decided by the answer rules, with the stand-in
/// on and alice away. Signed in as Alice Smith (alice@contoso.com), her own question skips, and
/// one from outside contoso.com takes a message. The entry as logged.
fn logged(home: &Path, asker: &str, text: &str, age: u64) -> proofkin::standin::log::Entry {
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    let question = proofkin::standin::Question {
        id: format!("message-{age}"),
        text: text.to_owned(),
        asker: proofkin::standin::parse_asker(asker).unwrap(),
        chat: "19:chat@thread.v2".to_owned(),
        at: proofkin::runs::unix_now() - age,
        outsiders: None,
        before: Vec::new(),
        after: Vec::new(),
        clarifies: None,
        chat_name: None,
        html: None,
    };
    let mut stand_in = proofkin::standin::StandIn::load(&profile.standin_path()).unwrap();
    stand_in.enabled = true;
    stand_in.away = proofkin::standin::Away::On;
    let owner = proofkin::standin::Owner::of(&profile);
    let judged = stand_in.judge(&owner, &question, &[], &profile.knowledge());
    proofkin::standin::log::record(&profile, &question, None, &judged).unwrap()
}

/// Without a standin.json, `show` prints the defaults (off, away auto, the label with the
/// display name of the profile's Work IQ account, everyone, no escalation contact, 5 replies
/// a day per asker and a 10-minute chat cooldown, no topics) and why the stand-in would not
/// be active now: it is off, the owner is not away and it has no topics yet. It writes
/// nothing.
#[test]
fn show_prints_the_defaults_and_why_the_stand_in_is_not_active() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let shown = standin(home, &["show"]);
    assert!(
        shown.starts_with("profile 'alice': the stand-in is off\n"),
        "{shown}"
    );
    for line in [
        row("away", "auto: it follows your Outlook automatic replies"),
        row("label", "\"Alice Smith's stand-in (AI)\", the default\n"),
        row("audience", "everyone\n"),
        row("escalation", "none\n"),
        row(
            "limits",
            "5 replies a day per asker, and at least 10m between two replies in a chat\n",
        ),
        row("topics", "none yet\n"),
    ] {
        assert!(shown.contains(&line), "{line:?} is not in:\n{shown}");
    }
    for line in [
        "\nit would not be active now:\n",
        "\n  - it is off; to turn it on: proofkin standin on --profile alice\n",
        "\n  - you are not away; to say you are: proofkin standin away on --profile alice\n",
        "\n  - it has no topics yet;",
    ] {
        assert!(shown.contains(line), "{line:?} is not in:\n{shown}");
    }
    assert!(
        !profile_dir(home).join("standin.json").exists(),
        "show wrote standin.json"
    );
}

/// Each command changes standin.json as it says, and `show` reflects the change: on and off,
/// away on, off and auto, the label, the audience (only some people, everyone but some, and
/// everyone again), the escalation contact (with and without a Teams user, then cleared) and
/// the limits (one at a time, keeping the other).
#[test]
fn each_command_changes_standin_json_and_show_reflects_it() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();

    let out = standin(home, &["on"]);
    assert!(out.contains("the stand-in is on"), "{out}");
    assert!(
        out.contains("would not be active now: you are not away, it has no topics yet"),
        "{out}"
    );
    assert_eq!(config(home)["enabled"], json!(true));
    let shown = standin(home, &["show"]);
    assert!(shown.starts_with("profile 'alice': the stand-in is on\n"));
    assert!(!shown.contains("it is off"), "{shown}");

    let out = standin(home, &["away", "on"]);
    assert!(out.contains("away is on: you are away"), "{out}");
    assert_eq!(config(home)["away"], json!("on"));
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("away", "on: you are away\n")),
        "{shown}"
    );
    assert!(!shown.contains("you are not away"), "{shown}");
    standin(home, &["away", "off"]);
    assert_eq!(config(home)["away"], json!("off"));
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("away", "off: you are not away\n")),
        "{shown}"
    );
    assert!(shown.contains("\n  - you are not away;"), "{shown}");
    standin(home, &["away", "auto"]);
    assert_eq!(config(home)["away"], json!("auto"));
    assert!(standin(home, &["show"]).contains(&row("away", "auto: ")));

    let out = standin(home, &["label", "Alice's stand-in (AI)"]);
    assert!(
        out.contains("label is \"Alice's stand-in (AI)\"\n"),
        "{out}"
    );
    assert_eq!(config(home)["label"], json!("Alice's stand-in (AI)"));
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("label", "\"Alice's stand-in (AI)\"\n")),
        "{shown}"
    );

    let out = standin(home, &["audience", "--allow", "sam@contoso.com,29:1a2b3c"]);
    assert!(
        out.contains("answers only sam@contoso.com, 29:1a2b3c"),
        "{out}"
    );
    assert_eq!(
        config(home)["audience"],
        json!({"everyone": false, "allow": ["sam@contoso.com", "29:1a2b3c"], "deny": []})
    );
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("audience", "only sam@contoso.com, 29:1a2b3c\n")),
        "{shown}"
    );
    standin(home, &["audience", "--deny", "someone@fabrikam.com"]);
    assert_eq!(
        config(home)["audience"],
        json!({"everyone": true, "allow": [], "deny": ["someone@fabrikam.com"]})
    );
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("audience", "everyone but someone@fabrikam.com\n")),
        "{shown}"
    );
    let out = standin(home, &["audience", "everyone"]);
    assert!(out.contains("the stand-in answers everyone\n"), "{out}");
    assert_eq!(
        config(home)["audience"],
        json!({"everyone": true, "allow": [], "deny": []})
    );
    assert!(standin(home, &["show"]).contains(&row("audience", "everyone\n")));

    let megan = "megan@contoso.com";
    standin(home, &["escalation", "Megan Bowen", "--teams-user", megan]);
    assert_eq!(
        config(home)["escalation"],
        json!({"name": "Megan Bowen", "teams_user": "megan@contoso.com"})
    );
    let shown = standin(home, &["show"]);
    let escalation = "Megan Bowen (Teams user megan@contoso.com)\n";
    assert!(shown.contains(&row("escalation", escalation)), "{shown}");
    standin(home, &["escalation", "Sam Lee"]);
    assert_eq!(config(home)["escalation"], json!({"name": "Sam Lee"}));
    assert!(standin(home, &["show"]).contains(&row("escalation", "Sam Lee\n")));
    let out = standin(home, &["escalation", "--clear"]);
    assert!(
        out.contains("the stand-in has no escalation contact"),
        "{out}"
    );
    assert_eq!(config(home).get("escalation"), None);
    assert!(standin(home, &["show"]).contains(&row("escalation", "none\n")));

    let limits = [
        "limits",
        "--per-asker-per-day",
        "3",
        "--chat-cooldown",
        "30m",
    ];
    let out = standin(home, &limits);
    assert!(
        out.contains("limits are 3 replies a day per asker, and at least 30m between"),
        "{out}"
    );
    assert_eq!(
        config(home)["limits"],
        json!({"replies_per_asker_per_day": 3, "chat_cooldown_secs": 1800})
    );
    standin(home, &["limits", "--chat-cooldown", "1h"]);
    assert_eq!(
        config(home)["limits"],
        json!({"replies_per_asker_per_day": 3, "chat_cooldown_secs": 3600})
    );
    let shown = standin(home, &["show"]);
    let limits = "3 replies a day per asker, and at least 1h between two replies in a chat\n";
    assert!(shown.contains(&row("limits", limits)), "{shown}");

    let out = standin(home, &["off"]);
    assert!(out.contains("the stand-in is off"), "{out}");
    assert_eq!(config(home)["enabled"], json!(false));
    let shown = standin(home, &["show"]);
    assert!(
        shown.starts_with("profile 'alice': the stand-in is off\n"),
        "{shown}"
    );
    assert!(shown.contains("\n  - it is off;"), "{shown}");
}

/// A label that doesn't end with `(AI)` gets " (AI)" added, and `label` and `show` say so.
/// standin.json keeps the label as given; an empty label is the default again.
#[test]
fn label_and_show_report_when_the_ai_marker_is_added() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let added =
        "\"Alice's AI assistant (AI)\", with \" (AI)\" added because a label must say it is an AI";

    let out = standin(home, &["label", "Alice's AI assistant"]);
    assert!(out.contains(added), "{out}");
    assert_eq!(config(home)["label"], json!("Alice's AI assistant"));
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("label", added)), "{shown}");

    let out = standin(home, &["label", ""]);
    assert!(
        out.contains("\"Alice Smith's stand-in (AI)\", the default"),
        "{out}"
    );
    assert_eq!(config(home).get("label"), None);
}

/// Commands keep what they don't change in standin.json, including the fields this version
/// doesn't know (ones inside topics, audience, escalation and limits), a watched channel
/// written by name only, the status_message setting, the topics and the never-answer subjects.
/// With topics, on and away on, the stand-in would be active now.
#[test]
fn commands_keep_the_fields_they_do_not_know() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let file = json!({
        "enabled": false,
        "away": "auto",
        "topics": [{
            "name": "payments-release",
            "description": "The payments release: dates, scope and status",
            "knowledge": ["payments-release"],
            "skills": [],
            "mcp": {},
            "mode": "answer",
            "saved_answers": 3
        }],
        "never": ["HR", "legal", "personal matters"],
        "audience": {"everyone": true, "allow": [], "deny": [], "groups": ["payments"]},
        "escalation": {"name": "Megan Bowen", "note": "on call in March"},
        "channels": [{"team": "Payments", "channel": "Releases"}],
        "status_message": true,
        "limits": {"replies_per_asker_per_day": 5, "per_question": 1}
    });
    std::fs::create_dir_all(profile_dir(home)).unwrap();
    let text = serde_json::to_string_pretty(&file).unwrap();
    std::fs::write(profile_dir(home).join("standin.json"), text).unwrap();

    let megan = "megan@contoso.com";
    let commands: [&[&str]; 6] = [
        &["on"],
        &["away", "on"],
        &["label", "Alice's AI assistant"],
        &["audience", "everyone"],
        &["escalation", "Megan Bowen", "--teams-user", megan],
        &["limits", "--chat-cooldown", "15m"],
    ];
    for args in commands {
        standin(home, args);
    }
    let mut expected = file;
    expected["enabled"] = json!(true);
    expected["away"] = json!("on");
    expected["label"] = json!("Alice's AI assistant");
    expected["escalation"]["teams_user"] = json!(megan);
    expected["limits"]["chat_cooldown_secs"] = json!(900);
    assert_eq!(config(home), expected);

    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("topics", "payments-release\n")),
        "{shown}"
    );
    assert!(shown.ends_with("\nit would be active now\n"), "{shown}");
}

/// Commands refuse values that can't work, say why, and change nothing: a limit of 0 or
/// over 50 replies a day, a chat cooldown under a minute or over a day, no limit at all, an
/// audience entry that isn't an email address or a Teams user ID, an escalation contact
/// without a name, and an away state that doesn't exist.
#[test]
fn commands_refuse_values_that_cannot_work() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    standin(home, &["on"]);
    let before = config(home);
    let cases: [(&[&str], &str); 10] = [
        (&["limits", "--per-asker-per-day", "0"], "turned off"),
        (&["limits", "--per-asker-per-day", "51"], "1 to 50"),
        (&["limits", "--chat-cooldown", "0m"], "from 1m to 1d"),
        (&["limits", "--chat-cooldown", "30s"], "from 1m to 1d"),
        (&["limits", "--chat-cooldown", "2d"], "from 1m to 1d"),
        (&["limits"], "give --per-asker-per-day"),
        (&["audience", "--allow", "Sam Lee"], "email address"),
        (&["audience", "--deny", "sam"], "email address"),
        (&["escalation", " "], "contact's name"),
        (&["away", "maybe"], "maybe"),
    ];
    for (args, why) in cases {
        let error = refused(home, args);
        assert!(error.contains(why), "{args:?}: {error}");
        assert_eq!(config(home), before, "{args:?} changed standin.json");
    }
}

/// `topic add` adds a topic to standin.json and prints it, then whether the stand-in would be
/// active now; its mode is answer unless it says take-message. Adding one with the name of a
/// topic the stand-in has, in any case, replaces that topic in its place, here with an expert
/// (`--expert`), whom it prints and standin.json keeps. `topic list` and `show` list the
/// topics with their knowledge, skills, MCP tools and mode. `topic remove` removes one by its
/// name in any case, and refuses one the stand-in doesn't have; once the last one is gone,
/// standin.json has no topics and `topic list` and `show` say how to add one.
#[test]
fn topic_add_list_and_remove_change_standin_json_and_show_lists_the_topics() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    let add = "proofkin standin topic add <name> --about \"<what it covers>\" --knowledge \
               <topics> --profile alice";
    let empty = format!("profile 'alice': the stand-in has no topics yet; to add one: {add}\n");
    assert_eq!(standin(home, &["topic", "list"]), empty);

    let args = topic_add(
        "payments-release",
        "The payments release: dates, scope and status",
        &[
            "--knowledge",
            "payments-release,onboarding",
            "--skills",
            "release-notes",
            "--mcp",
            "team-wiki=search_pages,get_page",
            "--mcp",
            "tickets=get_ticket",
        ],
    );
    let payments = [
        "payments-release: The payments release: dates, scope and status\n",
        "  mode       answer: it answers from the topic\n",
        "  knowledge  payments-release, onboarding\n",
        "  skills     release-notes\n",
        "  tools      team-wiki: search_pages, get_page; tickets: get_ticket\n",
    ]
    .concat();
    let inactive = "the stand-in would not be active now: it is off, you are not away\n";
    assert_eq!(
        standin(home, &args),
        [
            "profile 'alice': added the stand-in topic 'payments-release'\n",
            &payments,
            inactive,
        ]
        .concat()
    );
    assert_eq!(
        config(home)["topics"],
        json!([{
            "name": "payments-release",
            "description": "The payments release: dates, scope and status",
            "knowledge": ["payments-release", "onboarding"],
            "skills": ["release-notes"],
            "mcp": {"team-wiki": ["search_pages", "get_page"], "tickets": ["get_ticket"]},
            "mode": "answer"
        }])
    );

    let args = topic_add(
        "budget",
        "Budget questions",
        &["--knowledge", "team-practices", "--mode", "take-message"],
    );
    let budget = [
        "budget: Budget questions\n",
        "  mode       take-message: it only takes messages for you\n",
        "  knowledge  team-practices\n",
        "  skills     none\n",
        "  tools      none\n",
    ]
    .concat();
    assert_eq!(
        standin(home, &args),
        [
            "profile 'alice': added the stand-in topic 'budget'\n",
            &budget,
            inactive,
        ]
        .concat()
    );
    assert_eq!(
        config(home)["topics"][1],
        json!({
            "name": "budget",
            "description": "Budget questions",
            "knowledge": ["team-practices"],
            "skills": [],
            "mcp": {},
            "mode": "take-message"
        })
    );
    assert_eq!(
        standin(home, &["topic", "list"]),
        format!("profile 'alice': the stand-in has 2 topics\n{payments}{budget}")
    );
    let shown = standin(home, &["show"]);
    let indented: String = format!("{payments}{budget}")
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect();
    let topics = format!("{}{indented}", row("topics", "payments-release, budget\n"));
    assert!(shown.contains(&topics), "{shown}");
    assert!(!shown.contains("no topics"), "{shown}");

    standin(home, &["on"]);
    let out = standin(home, &["away", "on"]);
    assert!(out.ends_with("the stand-in would be active now\n"), "{out}");

    let args = topic_add(
        "Budget",
        "Budget questions and approvals",
        &[
            "--knowledge",
            "team-practices,onboarding",
            "--expert",
            " Megan Bowen ",
        ],
    );
    let budget = [
        "Budget: Budget questions and approvals\n",
        "  mode       answer: it answers from the topic\n",
        "  knowledge  team-practices, onboarding\n",
        "  skills     none\n",
        "  tools      none\n",
        "  expert     Megan Bowen\n",
    ]
    .concat();
    assert_eq!(
        standin(home, &args),
        [
            "profile 'alice': replaced the stand-in topic 'Budget'\n",
            &budget,
            "the stand-in would be active now\n",
        ]
        .concat()
    );
    let file = config(home);
    assert_eq!(file["topics"].as_array().unwrap().len(), 2);
    assert_eq!(file["topics"][0]["name"], json!("payments-release"));
    assert_eq!(
        file["topics"][1],
        json!({
            "name": "Budget",
            "description": "Budget questions and approvals",
            "knowledge": ["team-practices", "onboarding"],
            "skills": [],
            "mcp": {},
            "mode": "answer",
            "expert": "Megan Bowen"
        })
    );

    let out = standin(home, &["topic", "remove", "PAYMENTS-RELEASE"]);
    let removed = [
        "profile 'alice': removed the stand-in topic 'payments-release'\n",
        "the stand-in would be active now\n",
    ]
    .concat();
    assert_eq!(out, removed);
    let file = config(home);
    assert_eq!(file["topics"].as_array().unwrap().len(), 1);
    assert_eq!(file["topics"][0]["name"], json!("Budget"));
    let error = refused(home, &["topic", "remove", "payments-release"]);
    let gone = "the stand-in has no topic 'payments-release' (see proofkin standin topic list)";
    assert!(error.contains(gone), "{error}");
    assert_eq!(config(home), file);

    let out = standin(home, &["topic", "remove", "budget"]);
    let removed = [
        "profile 'alice': removed the stand-in topic 'Budget'\n",
        "the stand-in would not be active now: it has no topics yet\n",
    ]
    .concat();
    assert_eq!(out, removed);
    assert_eq!(config(home).get("topics"), None);
    assert_eq!(standin(home, &["topic", "list"]), empty);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("topics", "none yet\n")), "{shown}");
    let fix = format!("\n  - it has no topics yet; to add one: {add}\n");
    assert!(shown.ends_with(&fix), "{shown}");
}

/// `topic add` refuses, saying what is wrong, and changes nothing: knowledge that isn't a
/// topic of the profile's knowledge base, or `all`; a skill that doesn't exist; an MCP server
/// the profile doesn't have, or Work IQ; an MCP server without its tools named one by one, or
/// with a tool it doesn't let tasks call; `--mcp` without a server; a mode that doesn't
/// exist; the name `never`, which topic routing keeps for itself; no description; and no
/// knowledge.
#[test]
fn topic_add_refuses_what_the_profile_does_not_have() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    let knowledge = ["--knowledge", "team-practices"];
    let add = topic_add("budget", "Budget questions", &knowledge);
    standin(home, &add);
    let before = config(home);
    // Each would replace the topic budget, with one thing that can't work.
    let cases: [(&[&str], &str); 10] = [
        (&["--knowledge", "payroll"], "has no topic 'payroll'"),
        (&["--knowledge", "all"], "'all' would give it every topic"),
        (&["--skills", "release-notez"], "no skill 'release-notez'"),
        (&["--mcp", "wiki=search_pages"], "no MCP server 'wiki'"),
        (&["--mcp", "workiq=search"], "'workiq': it is Work IQ"),
        (&["--mcp", "team-wiki"], "'team-wiki' one by one"),
        (&["--mcp", "team-wiki=*"], "'team-wiki' one by one"),
        (&["--mcp", "tickets=close_ticket"], "call 'close_ticket'"),
        (&["--mcp", "=search_pages"], "--mcp takes an MCP server"),
        (&["--mode", "maybe"], "answer, take-message"),
    ];
    for (more, why) in cases {
        let error = refused(home, &[&add[..], more].concat());
        assert!(error.contains(why), "{more:?}: {error}");
        assert_eq!(config(home), before, "{more:?} changed standin.json");
    }

    let never = topic_add("never", "Subjects it never answers", &knowledge);
    let error = refused(home, &never);
    assert!(error.contains("can't be called 'never'"), "{error}");
    let error = refused(home, &topic_add("budget", "", &knowledge));
    assert!(error.contains("covers with --about"), "{error}");
    let blank = ["--knowledge", ""];
    let error = refused(home, &topic_add("budget", "Budget questions", &blank));
    assert!(error.contains("answers from with --knowledge"), "{error}");
    let error = refused(home, &topic_add("budget", "Budget questions", &[]));
    assert!(error.contains("--knowledge <TOPICS>"), "{error}");
    assert_eq!(config(home), before);
}

/// `topic set` sets how sure the stand-in must be to answer from a topic, keeping the rest of
/// it: `--post-at` and `--draft-at` in standin.json, which `topic set` and `topic list` print,
/// then `--fresh-days` alone keeping both, and `--default` taking all three off. It refuses,
/// changing nothing, a draft-at above the post-at, a score over 100, a freshness of 0 days, a
/// topic the stand-in doesn't have, nothing to set, and `--default` with a value. `topic add`
/// takes them too, refusing a post-at below the default draft-at. `confidence-label off` and
/// `on` set whether answers tell askers how sure they are, as `show` says, and `mark` refuses
/// a question the stand-in didn't answer.
#[test]
fn topic_set_and_add_set_a_topics_thresholds_and_refuse_crossed_ones() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let topic = |home: &Path| config(home)["topics"][0].clone();

    let out = standin(
        home,
        &[
            "topic",
            "set",
            "payments-release",
            "--post-at",
            "85",
            "--draft-at",
            "60",
        ],
    );
    let head = "profile 'alice': set the stand-in topic\npayments-release: The payments release\n";
    assert!(out.starts_with(head), "{out}");
    assert!(
        out.contains("\n  confidence post at 85, draft at 60\n"),
        "{out}"
    );
    let set = topic(home);
    assert_eq!(
        (&set["post_at"], &set["draft_at"]),
        (&json!(85), &json!(60))
    );
    assert_eq!(set.get("fresh_days"), None);
    let out = standin(
        home,
        &["topic", "set", "PAYMENTS-RELEASE", "--fresh-days", "90"],
    );
    assert!(out.contains("\n  fresh      90 days\n"), "{out}");
    let set = topic(home);
    let kept = (&set["post_at"], &set["draft_at"], &set["fresh_days"]);
    assert_eq!(kept, (&json!(85), &json!(60), &json!(90)));
    let listed = standin(home, &["topic", "list"]);
    assert!(
        listed.contains("  confidence post at 85, draft at 60\n"),
        "{listed}"
    );

    let before = config(home);
    let cases: [(&[&str], &str); 6] = [
        (
            &["payments-release", "--draft-at", "90"],
            "draft-at 90 is above post-at 85",
        ),
        (&["payments-release", "--post-at", "101"], "--post-at"),
        (
            &["payments-release", "--fresh-days", "0"],
            "fresh from 1 to 3650 days, not 0",
        ),
        (&["budget", "--post-at", "90"], "has no topic 'budget'"),
        (
            &["payments-release"],
            "give --post-at N, --draft-at N, --fresh-days DAYS, --default, --tone TONE or \
             --style NOTE",
        ),
        (
            &["payments-release", "--default", "--post-at", "90"],
            "--default",
        ),
    ];
    for (more, why) in cases {
        let error = refused(home, &[&["topic", "set"][..], more].concat());
        assert!(error.contains(why), "{more:?}: {error}");
        assert_eq!(config(home), before, "{more:?} changed standin.json");
    }

    let out = standin(home, &["topic", "set", "payments-release", "--default"]);
    assert!(!out.contains("confidence"), "{out}");
    let set = topic(home);
    for field in ["post_at", "draft_at", "fresh_days"] {
        assert_eq!(set.get(field), None, "{field}: {set}");
    }

    let knowledge = ["--knowledge", "payments-release"];
    let about = "The payments release";
    let strict = [&knowledge[..], &["--post-at", "70", "--draft-at", "40"]].concat();
    standin(home, &topic_add("payments-release", about, &strict));
    let set = topic(home);
    assert_eq!(
        (&set["post_at"], &set["draft_at"]),
        (&json!(70), &json!(40))
    );
    let before = config(home);
    let low = [&knowledge[..], &["--post-at", "40"]].concat();
    let error = refused(home, &topic_add("payments-release", about, &low));
    assert!(
        error.contains("draft-at 50 (the default) is above post-at 40"),
        "{error}"
    );
    assert_eq!(config(home), before);

    let out = standin(home, &["confidence-label", "off"]);
    assert!(out.contains("label off"), "{out}");
    assert_eq!(config(home)["confidence_label"], json!(false));
    assert!(standin(home, &["show"]).contains(&row("confidence", "label off")));
    standin(home, &["confidence-label", "on"]);
    assert_eq!(config(home)["confidence_label"], json!(true));
    assert!(standin(home, &["show"]).contains(&row("confidence", "label on")));

    let sam = "Sam Smith <sam@fabrikam.com>";
    let taken = logged(home, sam, "When is the offsite?", DAY);
    let error = refused(home, &["mark", &taken.id, "right"]);
    assert!(error.contains("wasn't answered"), "{error}");
}

/// `labels` sets the sensitivity labels of the Microsoft 365 content the stand-in's askers may
/// get in standin.json, widening or narrowing them, and `show` lists them: General and Public
/// until then. It refuses `unknown`, `off`, `*`, no label name and no labels at all, and
/// changes nothing.
#[test]
fn labels_change_standin_json_and_show_lists_them() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let only = "askers get Microsoft 365 content only with these sensitivity labels\n";
    let shown = standin(home, &["show"]);
    let default = format!("General, Public, the default: {only}");
    assert!(shown.contains(&row("labels", &default)), "{shown}");

    let said = "profile 'alice': the stand-in's labels are ";
    let out = standin(home, &["labels", "General,Public,Confidential"]);
    let wide = format!("General, Public, Confidential: {only}");
    assert_eq!(out, format!("{said}{wide}"));
    assert_eq!(
        config(home)["labels"],
        json!(["General", "Public", "Confidential"])
    );
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("labels", &wide)), "{shown}");

    let out = standin(home, &["labels", " Public , public", "unlabeled"]);
    assert_eq!(out, format!("{said}Public, unlabeled: {only}"));
    assert_eq!(config(home)["labels"], json!(["Public", "unlabeled"]));

    let before = config(home);
    let cases: [(&[&str], &str); 5] = [
        (&["labels", "General,unknown"], "can't include 'unknown'"),
        (&["labels", "off"], "can't be turned off"),
        (&["labels", "*"], "one by one"),
        (&["labels", ""], "give at least one label name"),
        (&["labels"], "<LABELS>"),
    ];
    for (args, why) in cases {
        let error = refused(home, args);
        assert!(error.contains(why), "{args:?}: {error}");
        assert_eq!(config(home), before, "{args:?} changed standin.json");
    }
}

/// `topic add` refuses a topic whose knowledge holds Microsoft 365 content with labels the
/// stand-in doesn't allow, whatever its mode, naming the knowledge base topic, those labels
/// and how to allow them, or content without label information, and changes nothing. Once
/// `labels` allows those labels, the topic is added.
#[test]
fn topic_add_refuses_knowledge_with_labels_its_askers_may_not_get() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    marked(home, "launch", &["General", "Confidential"]);
    marked(home, "notes", &[]);
    marked(home, "standup", &["General", "unknown"]);
    let knowledge = ["--knowledge", "team-practices"];
    standin(home, &topic_add("budget", "Budget questions", &knowledge));
    let before = config(home);

    let launch = ["--knowledge", "onboarding,launch"];
    let add = topic_add("launch", "The product launch", &launch);
    let confidential = "the knowledge base topic 'launch' holds Microsoft 365 content (labels: \
                        Confidential) that the stand-in's askers may not get: the stand-in \
                        allows General, Public. Give the topic other knowledge, or allow those \
                        labels with: proofkin standin labels General,Public,Confidential \
                        --profile alice";
    for mode in ["answer", "take-message"] {
        let mut args = add.clone();
        args.extend(["--mode", mode]);
        let error = refused(home, &args);
        assert!(error.contains(confidential), "{mode}: {error}");
        assert_eq!(config(home), before, "{mode} changed standin.json");
    }
    let notes = topic_add("notes", "Meeting notes", &["--knowledge", "notes"]);
    let error = refused(home, &notes);
    let unlabeled = "the knowledge base topic 'notes' holds Microsoft 365 content (labels: \
                     unlabeled) that the stand-in's askers may not get: the stand-in allows \
                     General, Public. Give the topic other knowledge, or allow those labels \
                     with: proofkin standin labels General,Public,unlabeled --profile alice";
    assert!(error.contains(unlabeled), "{error}");
    let standup = topic_add("standup", "The daily standup", &["--knowledge", "standup"]);
    let error = refused(home, &standup);
    let unknown = "the knowledge base topic 'standup' holds Microsoft 365 content without label \
                   information (its sensitivity isn't known) that the stand-in's askers may not \
                   get. Give the topic other knowledge";
    assert!(error.contains(unknown), "{error}");
    assert_eq!(config(home), before);

    standin(home, &["labels", "General,Public,Confidential,unlabeled"]);
    let out = standin(home, &add);
    let added = "profile 'alice': added the stand-in topic 'launch'\n";
    assert!(out.starts_with(added), "{out}");
    standin(home, &notes);
    let error = refused(home, &standup);
    assert!(error.contains(unknown), "{error}");
    let file = config(home);
    let names: Vec<&str> = file["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["budget", "launch", "notes"]);
}

/// Narrowing the labels keeps the topics, also one whose knowledge holds labels no longer
/// allowed: `labels` says it only takes messages and why, and so do `topic list` and `show`,
/// until the labels allow them again.
#[test]
fn narrowing_the_labels_keeps_the_topics_and_says_which_only_take_messages() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    marked(home, "launch", &["General", "Confidential"]);
    standin(home, &["labels", "General,Public,Confidential"]);
    let launch = ["--knowledge", "launch"];
    standin(home, &topic_add("launch", "The product launch", &launch));
    let payments = ["--knowledge", "payments-release"];
    let about = "The payments release";
    standin(home, &topic_add("payments", about, &payments));
    let before = config(home);

    let out = standin(home, &["labels", "General,Public"]);
    let why = "the knowledge base topic 'launch' holds Microsoft 365 content (labels: \
               Confidential) that the stand-in's askers may not get";
    assert_eq!(
        out,
        format!(
            "profile 'alice': the stand-in's labels are General, Public: askers get Microsoft \
             365 content only with these sensitivity labels\nthe topic 'launch' only takes \
             messages: {why}\n"
        )
    );
    let mut narrowed = before.clone();
    narrowed["labels"] = json!(["General", "Public"]);
    assert_eq!(config(home), narrowed);

    let warning = format!("  warning    it only takes messages: {why}\n");
    let listed = standin(home, &["topic", "list"]);
    let flagged = format!("  tools      none\n{warning}payments: The payments release\n");
    assert!(listed.contains(&flagged), "{listed}");
    assert_eq!(listed.matches("warning").count(), 1, "{listed}");
    let shown = standin(home, &["show"]);
    let labels = "General, Public: askers get Microsoft 365 content only with these sensitivity \
                  labels\n";
    assert!(shown.contains(&row("labels", labels)), "{shown}");
    assert!(shown.contains(&format!("\n    {warning}")), "{shown}");

    let out = standin(home, &["labels", "General,Public,Confidential"]);
    assert!(!out.contains("only takes messages"), "{out}");
    let listed = standin(home, &["topic", "list"]);
    assert!(!listed.contains("warning"), "{listed}");
    assert_eq!(config(home), before);
}

/// `topic add` refuses a topic whose knowledge base topic exists but can't be read (a
/// directory in its place, or a file that isn't UTF-8), whatever its mode and the labels: it
/// might hold any content. The error says that it couldn't be read and why, and nothing
/// changes. Once it can be read, the topic is added.
#[test]
fn topic_add_refuses_knowledge_it_cannot_read() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    let kb = profile_dir(home).join("knowledge");
    std::fs::create_dir(kb.join("launch.md")).unwrap();
    std::fs::write(kb.join("notes.md"), b"\xff\xfe\x80").unwrap();
    standin(home, &["labels", "General,Public,Confidential,unlabeled"]);
    let knowledge = ["--knowledge", "team-practices"];
    standin(home, &topic_add("budget", "Budget questions", &knowledge));
    let before = config(home);

    for name in ["launch", "notes"] {
        let knowledge = format!("onboarding,{name}");
        let add = topic_add(name, "What it holds", &["--knowledge", knowledge.as_str()]);
        for mode in ["answer", "take-message"] {
            let mut args = add.clone();
            args.extend(["--mode", mode]);
            let error = refused(home, &args);
            let why = why_unreadable(&error, "", name);
            let refusal = format!(
                "the knowledge base topic '{name}' couldn't be read ({why}), so it counts as \
                 holding content the stand-in's askers may not get. Try again once it can be \
                 read, or give the topic other knowledge"
            );
            assert!(error.contains(&refusal), "{mode}: {error}");
            assert_eq!(config(home), before, "{name} {mode} changed standin.json");
        }
    }

    std::fs::remove_dir(kb.join("launch.md")).unwrap();
    marked(home, "launch", &["Confidential"]);
    std::fs::write(kb.join("notes.md"), "Meeting notes.\n").unwrap();
    for name in ["launch", "notes"] {
        let knowledge = format!("onboarding,{name}");
        let add = topic_add(name, "What it holds", &["--knowledge", knowledge.as_str()]);
        let out = standin(home, &add);
        let added = format!("profile 'alice': added the stand-in topic '{name}'\n");
        assert!(out.starts_with(&added), "{out}");
    }
    let file = config(home);
    let names: Vec<&str> = file["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["budget", "launch", "notes"]);
}

/// A topic whose knowledge base topic can no longer be read (a file that isn't UTF-8, or a
/// directory in its place) only takes messages, whatever the labels allow: `labels`, `topic
/// list` and `show` say so and why, and the topics are kept. Once the knowledge base topic can
/// be read again, or is removed (a removed one holds nothing), none of them warns.
#[test]
fn a_topic_only_takes_messages_while_its_knowledge_cannot_be_read() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    let payments = ["--knowledge", "payments-release"];
    let about = "The payments release";
    standin(home, &topic_add("payments", about, &payments));
    let practices = ["--knowledge", "onboarding,team-practices"];
    let about = "How the team works";
    standin(home, &topic_add("practices", about, &practices));
    let topics = config(home)["topics"].clone();
    let kb = profile_dir(home).join("knowledge");
    std::fs::write(kb.join("payments-release.md"), b"\xff\xfe\x80").unwrap();
    std::fs::remove_file(kb.join("team-practices.md")).unwrap();
    std::fs::create_dir(kb.join("team-practices.md")).unwrap();

    let out = standin(home, &["labels", "General,Public,Confidential,unlabeled"]);
    let only = |topic: &str| format!("the topic '{topic}' only takes messages: ");
    let not_utf8 = why_unreadable(&out, &only("payments"), "payments-release");
    let directory = why_unreadable(&out, &only("practices"), "team-practices");
    assert_eq!(out.matches("only takes messages").count(), 2, "{out}");
    let warning = |knowledge: &str, why: &str| {
        format!(
            "  warning    it only takes messages: the knowledge base topic '{knowledge}' \
             couldn't be read ({why}), so it counts as holding content the stand-in's askers \
             may not get\n"
        )
    };
    let payments_warning = warning("payments-release", not_utf8);
    let practices_warning = warning("team-practices", directory);
    let listed = standin(home, &["topic", "list"]);
    let flagged = format!("  tools      none\n{payments_warning}practices: How the team works\n");
    assert!(listed.contains(&flagged), "{listed}");
    assert!(listed.ends_with(&practices_warning), "{listed}");
    assert_eq!(listed.matches("warning").count(), 2, "{listed}");
    let shown = standin(home, &["show"]);
    for line in [&payments_warning, &practices_warning] {
        assert!(shown.contains(&format!("\n    {line}")), "{shown}");
    }
    assert_eq!(config(home)["topics"], topics);

    std::fs::write(kb.join("payments-release.md"), "The payments release.\n").unwrap();
    std::fs::remove_dir(kb.join("team-practices.md")).unwrap();
    let out = standin(home, &["labels", "General,Public"]);
    assert!(!out.contains("only takes messages"), "{out}");
    let listed = standin(home, &["topic", "list"]);
    assert!(!listed.contains("warning"), "{listed}");
    let shown = standin(home, &["show"]);
    assert!(!shown.contains("warning"), "{shown}");
    assert_eq!(config(home)["topics"], topics);
}

/// A new stand-in never answers the default subjects: `never list` and `show` list them, and
/// write nothing. `never remove` removes one, a default one too, whatever its case, and
/// standin.json keeps the subjects left, so later runs don't bring it back. `never add` adds
/// one after the others, and adding one the list has already, in any case, changes nothing.
/// Once the last one is removed, standin.json keeps the empty list, and `never list` and
/// `show` say so.
#[test]
fn never_add_remove_and_list_change_standin_json_and_show_lists_the_subjects() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let lines = |indent: &str, subjects: &[&str]| -> String {
        subjects.iter().map(|s| format!("{indent}{s}\n")).collect()
    };
    let defaults = [
        "compensation and pay",
        "HR matters",
        "legal matters",
        "health",
        "personal matters",
        "passwords and secrets",
    ];
    let never = "it takes a message for you instead of answering questions about them";
    let listed = "profile 'alice': the stand-in's never-answer list has";
    let out = standin(home, &["never", "list"]);
    let default = format!("6 subjects, the default: {never}\n");
    assert_eq!(out, format!("{listed} {default}{}", lines("  ", &defaults)));
    let shown = standin(home, &["show"]);
    let rows = format!("{default}{}  topics ", lines("    ", &defaults));
    assert!(shown.contains(&row("never", &rows)), "{shown}");
    let file = profile_dir(home).join("standin.json");
    assert!(!file.exists(), "never list or show wrote standin.json");

    let out = standin(home, &["never", "remove", " Health"]);
    let removed = "profile 'alice': removed \"health\" from the stand-in's never-answer list\n";
    assert_eq!(out, removed);
    let mut subjects = defaults.to_vec();
    subjects.retain(|&subject| subject != "health");
    assert_eq!(config(home)["never"], json!(subjects));
    standin(home, &["on"]);
    assert_eq!(config(home)["never"], json!(subjects));
    let out = standin(home, &["never", "list"]);
    let five = format!("5 subjects: {never}\n");
    assert_eq!(out, format!("{listed} {five}{}", lines("  ", &subjects)));

    let out = standin(home, &["never", "add", "  travel plans "]);
    let added = "profile 'alice': added \"travel plans\" to the stand-in's never-answer list\n";
    assert_eq!(out, added);
    subjects.push("travel plans");
    assert_eq!(config(home)["never"], json!(subjects));
    let out = standin(home, &["never", "add", "TRAVEL PLANS"]);
    let there = "profile 'alice': \"travel plans\" is on the stand-in's never-answer list \
                 already\n";
    assert_eq!(out, there);
    assert_eq!(config(home)["never"], json!(subjects));
    let shown = standin(home, &["show"]);
    let rows = format!("6 subjects: {never}\n{}  topics ", lines("    ", &subjects));
    assert!(shown.contains(&row("never", &rows)), "{shown}");

    for &subject in &subjects {
        standin(home, &["never", "remove", subject]);
    }
    assert_eq!(config(home)["never"], json!([]));
    let out = standin(home, &["never", "list"]);
    let empty = "profile 'alice': the stand-in's never-answer list is empty; to add a subject: \
                 proofkin standin never add \"<subject>\" --profile alice\n";
    assert_eq!(out, empty);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("never", "none\n  topics ")), "{shown}");
    standin(home, &["never", "add", "health"]);
    assert_eq!(config(home)["never"], json!(["health"]));
    assert_eq!(config(home)["enabled"], json!(true));
}

/// `never add` refuses an empty subject and one of more than one line, and `never remove` an
/// empty subject and one the list doesn't have, saying why and changing nothing.
#[test]
fn never_add_and_remove_refuse_what_cannot_work() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    standin(home, &["never", "remove", "health"]);
    let before = config(home);
    let cases: [(&[&str], &str); 5] = [
        (
            &["never", "add", " "],
            "should never answer, like \"travel plans\"",
        ),
        (
            &["never", "add", "travel\nplans"],
            "one line of text, not \"travel\\nplans\"",
        ),
        (
            &["never", "remove", "Health"],
            "has no subject \"Health\" (see proofkin",
        ),
        (&["never", "remove", ""], "give the subject to remove"),
        (&["never", "add"], "<SUBJECT>"),
    ];
    for (args, why) in cases {
        let error = refused(home, args);
        assert!(error.contains(why), "{args:?}: {error}");
        assert_eq!(config(home), before, "{args:?} changed standin.json");
    }
}

/// `standin ask` judges a question as if the stand-in were on and alice away, though it is
/// off, and prints who asked, the question, the decision, the rule that made it, why, and the
/// reply the asker would get. A question no rule stops goes to the model, and with alice's
/// profile signed in to no provider it takes a message, giving the rules' reason and why;
/// one about a never-answer subject, and one from outside alice's organization, get the
/// take-a-message reply too, which starts with the label, the one alice sets too; alice
/// herself gets no reply.
#[test]
fn ask_shows_the_decision_its_reason_and_the_reply() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let adele = "Adele Vance <adele@contoso.com>";
    let question = "When does the payments release ship?";
    let decided = "take-message (rule 8)";
    let candidate = "no rule stopped it: the model routes it to a topic that answers \
                     (payments-release) or takes a message";
    let message = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for \
                   them. For urgent issues, contact Megan Bowen.";
    assert_eq!(
        ask(home, adele, question, &[]),
        trial_with_reasons(adele, question, decided, &[candidate, NO_MODEL], message)
    );

    let pay = "What's the compensation and pay policy?";
    let never = "the question mentions \"compensation and pay\", a subject the stand-in never \
                 answers";
    assert_eq!(
        ask(home, adele, pay, &[]),
        trial(adele, pay, "take-message (rule 5)", never, message)
    );

    let alice = "Alice Smith <alice@contoso.com>";
    let you = "the asker is you";
    let nothing = "none: the asker sees nothing";
    assert_eq!(
        ask(home, alice, question, &[]),
        trial(alice, question, "skip (rule 2)", you, nothing)
    );

    let sam = "sam@fabrikam.com";
    let outside = "the asker is outside your organization (contoso.com)";
    assert_eq!(
        ask(home, sam, question, &[]),
        trial(sam, question, "take-message (rule 6)", outside, message)
    );

    standin(home, &["label", "Alice's helper"]);
    let helped = "Alice's helper (AI): Alice Smith is out. I've saved your question for them. \
                  For urgent issues, contact Megan Bowen.";
    assert_eq!(
        ask(home, sam, question, &[]),
        trial(sam, question, "take-message (rule 6)", outside, helped)
    );
}

#[test]
fn ask_gives_the_model_each_file_and_link_as_data_without_changing_the_question() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::profile::{CodexAuth, GithubAuth};

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let mut profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    profile.config.codex = Some(CodexAuth::Login);
    profile.config.github = Some(GithubAuth::Gh {
        user: "alice".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            path: home.join("app"),
            slug: "acme/app".into(),
            host: "github.com".into(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let gh = home.join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    std::fs::write(home.join("gh.cjs"), include_str!("fixtures/tracker_gh.cjs")).unwrap();
    if cfg!(windows) {
        std::fs::write(&gh, "@node \"%~dp0gh.cjs\" %*\r\n").unwrap();
    } else {
        std::fs::write(&gh, "#!/bin/sh\nexec node \"${0%/*}/gh.cjs\" \"$@\"\n").unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bin = home.join("node_modules/@openai/codex/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("codex.js"), "console.log('Logged in')").unwrap();
    let bridge = home.join("bridge.mjs");
    std::fs::write(
        &bridge,
        r#"import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
for await (const line of createInterface({ input: process.stdin })) {
  const { id, prompt } = JSON.parse(line);
  if (prompt?.includes("You route a question")) {
    writeFileSync(new URL("routing.txt", import.meta.url), prompt);
  }
  console.log(JSON.stringify({ id, ok: true, text: '{"topic":"none"}' }));
}"#,
    )
    .unwrap();
    std::fs::write(home.join("release notes.md"), "First draft").unwrap();
    std::fs::write(home.join("date.txt"), "Next Friday").unwrap();
    let link = "https://github.com/acme/app/blob/main/dates.md";
    let question = "When does the payments release ship?";
    let out = Command::new(EXE)
        .current_dir(home)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("PROOFKIN_GH", gh)
        .env("PROOFKIN_TEST_GH_LOCKS", home.join("gh-locks"))
        .args(["standin", "ask", "--as", "adele@contoso.com", question])
        .args(["--file", "release notes.md", "--file", "date.txt"])
        .args(["--link", link, "--link", link])
        .args(["--profile", "alice", "--json", "--bridge"])
        .arg(bridge)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let trial: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(trial["question"], question);
    let prompt = std::fs::read_to_string(home.join("routing.txt"))
        .unwrap_or_else(|e| panic!("{e}: {trial}"));
    for (source, text, count) in [
        ("document:release notes.md", "First draft", 1),
        ("document:date.txt", "Next Friday", 1),
        (
            "link:github.com/acme/app/blob/main/dates.md",
            "Linked release calendar",
            2,
        ),
    ] {
        assert_eq!(
            prompt
                .matches(&proofkin::boundary::wrap(source, text))
                .count(),
            count
        );
        assert!(!trial.to_string().contains(text));
    }
    assert!(!profile.dir.join("standin").exists());
}

#[test]
fn ask_checks_file_and_link_limits_before_reading_remote_attachments() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let file = home.join("notes.txt");
    std::fs::write(&file, "Notes").unwrap();
    let file = file.to_str().unwrap();
    let link = "https://github.com/acme/app/issues/1";
    let m365 = "https://contoso.sharepoint.com/docs/date.docx";
    let check = |options: &[&str], why: &str| {
        let mut args = vec!["ask", "--as", "adele@contoso.com", "When?"];
        args.extend_from_slice(options);
        let error = refused(home, &args);
        assert!(error.contains(why), "{error}");
    };
    let mut six = ["--file", file].repeat(4);
    six.extend(["--m365", m365].repeat(2));
    check(&six, "6 documents");
    check(&["--link", link].repeat(6), "6 links");
    check(
        &["--link", link, "--link", "not a link"],
        "isn't a link Proofkin reads",
    );
    check(&["--link", link], "isn't a repository this agent links");
    check(&["--m365", link], "not a SharePoint or OneDrive link");
    check(&["--m365", m365], "Work IQ");
    std::fs::write(
        file,
        vec![b'x'; proofkin::attachments::MAX_DOCUMENT_BYTES + 1],
    )
    .unwrap();
    check(&["--link", link, "--file", file], "larger than 10 MB");
}

/// `standin ask --json` gives the same as JSON: the profile, how it was judged, the asker
/// (their ID, name, address and organization, and that they aren't a bot), the question, the
/// decision, its rule, why, every reason in order, and the reply, null when there is none.
#[test]
fn ask_json_gives_the_decision_as_json() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let adele = "Adele Vance <adele@contoso.com>";
    let health = "Is Alice's health okay?";
    let judged: Value = serde_json::from_str(&ask(home, adele, health, &["--json"])).unwrap();
    let note = "judged as if the stand-in were on and you away: nothing is kept, and it counts \
                toward no limit";
    let asker = json!({
        "id": "adele@contoso.com",
        "name": "Adele Vance",
        "email": "adele@contoso.com",
        "bot": false,
        "organization": "contoso.com"
    });
    let never = "the question mentions \"health\", a subject the stand-in never answers";
    let message = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for \
                   them. For urgent issues, contact Megan Bowen.";
    // Without a model, the writing step leaves the template reply, saying why.
    let writing = json!({
        "tone": { "tone": "professional", "from": "default" },
        "template": NOT_WRITTEN,
    });
    assert_eq!(
        judged,
        json!({
            "profile": "alice",
            "note": note,
            "asker": asker,
            "question": health,
            "decision": "take-message",
            "rule": 5,
            "reason": never,
            "reasons": [never],
            "reply": message,
            "writing": writing
        })
    );

    let question = "When does the payments release ship?";
    let judged: Value = serde_json::from_str(&ask(home, adele, question, &["--json"])).unwrap();
    let candidate = "no rule stopped it: the model routes it to a topic that answers \
                     (payments-release) or takes a message";
    assert_eq!(
        judged,
        json!({
            "profile": "alice",
            "note": note,
            "asker": asker,
            "question": question,
            "decision": "take-message",
            "rule": 8,
            "reason": NO_MODEL,
            "reasons": [candidate, NO_MODEL],
            "reply": message,
            "writing": writing
        })
    );

    let alice = "Alice Smith <alice@contoso.com>";
    let judged: Value = serde_json::from_str(&ask(home, alice, question, &["--json"])).unwrap();
    assert_eq!(judged["decision"], json!("skip"));
    assert_eq!(judged["rule"], json!(2));
    assert_eq!(judged["reply"], Value::Null);

    let sam = "sam@fabrikam.com";
    let judged: Value = serde_json::from_str(&ask(home, sam, question, &["--json"])).unwrap();
    let outsider = json!({
        "id": sam,
        "name": sam,
        "email": sam,
        "bot": false,
        "organization": "fabrikam.com"
    });
    assert_eq!(judged["asker"], outsider);
    assert_eq!(judged["decision"], json!("take-message"));
    assert_eq!(judged["rule"], json!(6));
    assert_eq!(judged["reply"], json!(message));
}

/// `standin ask` keeps nothing and counts toward no limit: with a daily limit of one reply
/// per asker, the same asker gets the same decision for the same question again and again,
/// with no reply per question, chat cooldown or daily limit stopping it, and for other
/// questions too. The profiles home stays as it was, with no stand-in log, the stand-in off
/// and away auto.
#[test]
fn ask_keeps_nothing_and_counts_toward_no_limit() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    standin(home, &["limits", "--per-asker-per-day", "1"]);
    let before = files(home);
    let adele = "Adele Vance <adele@contoso.com>";
    let question = "When does the payments release ship?";
    let candidate = "\n  decision  take-message (rule 8)\n  reasons   ";
    let first = ask(home, adele, question, &[]);
    assert!(first.contains(candidate), "{first}");
    assert!(first.contains(NO_MODEL), "{first}");
    for _ in 0..3 {
        assert_eq!(ask(home, adele, question, &[]), first);
    }
    let as_json = ask(home, adele, question, &["--json"]);
    let as_json: Value = serde_json::from_str(&as_json).unwrap();
    assert_eq!(as_json["decision"], json!("take-message"));
    assert_eq!(as_json["rule"], json!(8));
    let pay = ask(home, adele, "What's the compensation and pay policy?", &[]);
    let message = "\n  decision  take-message (rule 5)\n";
    assert!(pay.contains(message), "{pay}");
    let other = ask(home, adele, "Who owns the payments release?", &[]);
    assert!(other.contains(candidate), "{other}");

    assert_eq!(files(home), before, "standin ask changed the profiles home");
    assert!(!profile_dir(home).join("standin").exists());
    assert_eq!(config(home)["enabled"], json!(false));
    assert_eq!(config(home)["away"], json!("auto"));
}

/// `proofkin profile <args> --profile alice` with the profiles in `home`, which must succeed:
/// what it prints.
fn profile_set(home: &Path, args: &[&str]) -> String {
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .args(["profile", "set"])
        .args(args)
        .args(["--profile", "alice"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "profile set {args:?} failed: {stderr}"
    );
    String::from_utf8(out.stdout).unwrap()
}

/// alice's `profile.json`.
fn profile_json(home: &Path) -> Value {
    let text = std::fs::read_to_string(profile_dir(home).join("profile.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// `proofkin profile set name` gives the owner a name, which the stand-in calls them by in
/// place of their Work IQ display name and the profile's name: `show`'s label and away line,
/// `ask`'s reply and the digest. It renames nothing, and empty clears it. `standin
/// away-message` sets the away line, with {name} and {until} filled in ("further notice"
/// without a known end), and refuses one of more than 300 characters, saying so and changing
/// nothing.
#[test]
fn profile_set_name_and_away_message_name_the_owner_in_show_ask_and_the_digest() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let set = profile_set(home, &["name", "  Belton Albert "]);
    assert_eq!(
        set,
        "profile 'alice': your name is \"Belton Albert\"; the stand-in calls you that in its \
         replies, its label, its digest and Try it\n"
    );
    assert_eq!(profile_json(home)["display_name"], "Belton Albert");
    assert_eq!(profile_json(home)["workiq"]["display_name"], "Alice Smith");
    assert!(profile_dir(home).is_dir(), "nothing is renamed");
    let label = row("label", "\"Belton Albert's stand-in (AI)\", the default\n");
    assert!(standin(home, &["show"]).contains(&label));

    let message = "{name} is on leave until {until}.";
    let said = standin(home, &["away-message", message]);
    assert!(said.contains(&format!("{message:?}, yours: ")), "{said}");
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("away line", &format!("{message:?}, yours"))),
        "{shown}"
    );
    let adele = "Adele Vance <adele@contoso.com>";
    let pay = "What's the compensation and pay policy?";
    let never = "the question mentions \"compensation and pay\", a subject the stand-in never \
                 answers";
    let reply = "Belton Albert's stand-in (AI): Belton Albert is on leave until further notice. \
                 For urgent issues, contact Megan Bowen.";
    assert_eq!(
        ask(home, adele, pay, &[]),
        trial(adele, pay, "take-message (rule 5)", never, reply)
    );
    let digest = standin(home, &["digest", "--since", "1d"]);
    assert!(
        digest.starts_with("Belton Albert's stand-in: the digest from "),
        "{digest}"
    );

    let long = "x".repeat(301);
    let error = refused(home, &["away-message", &long]);
    let why = "an away message has at most 300 characters, not 301";
    assert!(error.contains(why), "{error}");
    assert_eq!(config(home)["away_message"], message);

    let cleared = profile_set(home, &["name", ""]);
    assert_eq!(
        cleared,
        "profile 'alice': your name is cleared; the stand-in calls you \"Alice Smith\", the \
         display name of your Work IQ account\n"
    );
    assert_eq!(profile_json(home).get("display_name"), None);
    let label = row("label", "\"Alice Smith's stand-in (AI)\", the default\n");
    assert!(standin(home, &["show"]).contains(&label));
}

/// `standin ask` refuses an asker without an email address, a missing asker and an empty
/// question, saying how to give them, and keeps nothing.
#[test]
fn ask_refuses_an_asker_without_an_address_and_an_empty_question() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let before = files(home);
    let question = "When does the payments release ship?";
    for asker in ["Adele Vance", "Adele Vance <adele>"] {
        let error = refused(home, &["ask", "--as", asker, question]);
        let why = format!(
            "give the asker as \"Name <email>\", like \"Adele Vance <adele@contoso.com>\", not \
             {asker:?}"
        );
        assert!(error.contains(&why), "{asker}: {error}");
    }
    let error = refused(home, &["ask", question]);
    assert!(error.contains("--as <ASKER>"), "{error}");
    let adele = "Adele Vance <adele@contoso.com>";
    let error = refused(home, &["ask", "--as", adele, " "]);
    let why = "give the question to ask, like \"When does the payments release ship?\"";
    assert!(error.contains(why), "{error}");
    assert_eq!(files(home), before, "a refused ask changed something");
}

/// `standin model` sets the model that routes questions and answers them, trimmed, in
/// standin.json, and `show` names it; `default`, in any case, goes back to the profile's
/// default model, which standin.json leaves out. It refuses a name that can't be a model's,
/// changing nothing. While the profile is signed in to no provider, it warns that no model can
/// answer yet, saying how to sign in; once it is signed in, it doesn't.
#[test]
fn model_sets_the_model_and_default_goes_back_to_the_profiles() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let default = "the profile's default model";
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("model", &format!("{default}\n"))),
        "{shown}"
    );
    assert_eq!(config(home).get("model"), None);

    let out = run(home, &["model", " claude-sonnet-4.5 "]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let set = "profile 'alice': the stand-in routes questions and answers them with";
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, format!("{set} claude-sonnet-4.5\n"));
    let warning = "warning: no model can answer yet, so the stand-in takes a message: the \
                   profile isn't signed in to a provider: proofkin auth login copilot --profile \
                   alice\n";
    assert!(stderr.contains(warning), "{stderr}");
    assert_eq!(config(home)["model"], json!("claude-sonnet-4.5"));
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("model", "claude-sonnet-4.5\n")),
        "{shown}"
    );

    let before = config(home);
    let error = refused(home, &["model", "gpt 6!"]);
    assert!(error.contains("\"gpt 6!\" isn't a model name"), "{error}");
    assert_eq!(config(home), before, "a refused model changed standin.json");

    let path = profile_dir(home).join("profile.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut account: Value = serde_json::from_str(&text).unwrap();
    account["claude"] = json!({"source": "login"});
    std::fs::write(&path, account.to_string()).unwrap();
    let out = run(home, &["model", "claude-opus-5"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, format!("{set} claude-opus-5\n"));
    assert!(!stderr.contains("warning"), "{stderr}");
    assert_eq!(config(home)["model"], json!("claude-opus-5"));

    assert_eq!(
        standin(home, &["model", "Default"]),
        format!("{set} {default}\n")
    );
    assert_eq!(config(home).get("model"), None);
    let shown = standin(home, &["show"]);
    assert!(
        shown.contains(&row("model", &format!("{default}\n"))),
        "{shown}"
    );
}

/// `standin agent NAME` sets the stand-in agent only to a factory agent with an active
/// release the stand-in can use: it refuses a name that can't be an agent's, an agent the
/// factory doesn't have, and a draft from the stand-in template that has no release yet,
/// saying how to make one, changing nothing. Without an agent, and after `agent default`,
/// the stand-in answers by the built-in instructions, the stand-in template's, on its own
/// model, which standin.json leaves out and `show` says.
#[test]
fn agent_refuses_an_agent_without_a_release_and_default_keeps_the_built_in_instructions() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let none = "none: it answers by the built-in instructions, the stand-in template's (Teams \
                replies will need a stand-in agent release that passed its evals)\n";
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("agent", none)), "{shown}");
    assert_eq!(config(home).get("agent"), None);

    let path = profile_dir(home).join("profile.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut account: Value = serde_json::from_str(&text).unwrap();
    account["codex"] = json!({"source": "login"});
    std::fs::write(&path, account.to_string()).unwrap();
    let drafted = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .args(["factory", "new", "standin", "--template", "stand-in"])
        .args(["--profile", "alice"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&drafted.stderr);
    assert!(drafted.status.success(), "factory new failed: {stderr}");

    let before = config(home);
    for (name, why) in [
        ("bad name!", "\"bad name!\" can't name an agent"),
        (
            "nobody",
            "the agent factory has no agent 'nobody': draft one from the stand-in template \
             (proofkin factory new nobody --template stand-in --profile alice)",
        ),
        (
            "standin",
            "standin has no active release: evaluate it (proofkin factory evaluate standin \
             --yes --profile alice) and release it",
        ),
    ] {
        let error = refused(home, &["agent", name]);
        assert!(error.contains(why), "{name}: {error}");
        assert_eq!(config(home), before, "a refused agent changed standin.json");
    }

    let out = run(home, &["agent", "Default"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let built_in = "profile 'alice': the stand-in answers by the built-in instructions, the \
                    stand-in template's, with the profile's default model\n";
    assert_eq!(stdout, built_in);
    assert!(!stderr.contains("warning"), "{stderr}");
    assert_eq!(config(home).get("agent"), None);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("agent", none)), "{shown}");
    let model = "the profile's default model\n";
    assert!(shown.contains(&row("model", model)), "{shown}");
}

/// `queue` lists the questions the stand-in took a message for that wait for alice, oldest
/// first, with who asked, where, the question, the decision and the reply, and how to mark one
/// done; it leaves out skipped questions and taken messages 90 days old. `queue done <id>`
/// marks one done: it leaves the queue but stays in the log. `queue done` refuses an ID the
/// log doesn't have, a question the stand-in didn't take a message for, and a missing ID.
#[test]
fn queue_lists_taken_messages_until_queue_done_marks_them() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let none = "profile 'alice': no questions wait for you\n";
    assert_eq!(standin(home, &["queue"]), none);
    let sam = "Sam Smith <sam@fabrikam.com>";
    let alice = "Alice Smith <alice@contoso.com>";
    let older = logged(home, sam, "When is the offsite?", 3 * DAY);
    let newer = logged(home, sam, "Who approves the budget?", DAY);
    let skipped = logged(home, alice, "Note to self: book the room", 60);
    let expired = logged(home, sam, "Is the old plan still on?", 90 * DAY);

    let waiting = standin(home, &["queue"]);
    let head = "profile 'alice': 2 questions wait for you\n";
    assert!(waiting.starts_with(head), "{waiting}");
    let at = |id: &str| waiting.find(id).unwrap();
    assert!(at(&older.id) < at(&newer.id), "{waiting}");
    assert!(!waiting.contains(&skipped.id), "{waiting}");
    assert!(!waiting.contains(&expired.id), "{waiting}");
    for part in [
        "  asker     Sam Smith (sam@fabrikam.com)\n",
        "  where     19:chat@thread.v2\n",
        "  question  \"When is the offsite?\"\n",
        "  decision  take-message (rule 6)\n",
        "Alice Smith is out. I've saved your question for them.\n",
        "\nOnce you have answered one yourself: proofkin standin queue done <id> --profile alice\n",
    ] {
        assert!(waiting.contains(part), "{part:?} isn't in:\n{waiting}");
    }
    let listed = standin(home, &["queue", "--json"]);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    assert_eq!(listed[0]["id"], json!(older.id));
    assert_eq!(listed[0]["decision"], json!("take-message"));
    assert_eq!(listed[1]["question"], json!("Who approves the budget?"));

    let id = older.id.as_str();
    let done = standin(home, &["queue", "done", id]);
    let said = format!("the question {id} from Sam Smith is done: it left the queue\n");
    assert_eq!(done, format!("profile 'alice': {said}"));
    let waiting = standin(home, &["queue"]);
    let head = "profile 'alice': 1 question waits for you\n";
    assert!(waiting.starts_with(head), "{waiting}");
    assert!(waiting.contains(&newer.id), "{waiting}");
    assert!(!waiting.contains(id), "{waiting}");
    let log = standin(home, &["log"]);
    assert!(log.contains(&format!("\n{id}  ")), "{log}");
    assert!(log.contains("\n  done      "), "{log}");

    let error = refused(home, &["queue", "done", "nope"]);
    let why = "the stand-in's log has no question \"nope\"";
    assert!(error.contains(why), "{error}");
    let id = skipped.id.as_str();
    let error = refused(home, &["queue", "done", id]);
    let why = format!("the question {id} isn't in the queue: the stand-in decided skip");
    assert!(error.contains(&why), "{error}");
    let error = refused(home, &["queue", "done"]);
    assert!(error.contains("<ID>"), "{error}");
}

/// `queue answer <id> --text TEXT --save-to TOPIC` adds the question and alice's answer to
/// the knowledge of the stand-in topic as an FAQ entry, answered by Alice Smith on the day,
/// marks the question done (it leaves the queue) and logs the answer with where it was saved.
/// It refuses an answer without --text, one with neither --send nor --save-to, a topic the
/// stand-in doesn't have and a question that no longer waits, changing nothing.
#[test]
fn queue_answer_saves_the_answer_to_a_topic_as_an_faq_entry_and_marks_it_done() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let sam = "Sam Smith <sam@fabrikam.com>";
    let first = logged(home, sam, "Who approves the payments release?", DAY);
    let second = logged(home, sam, "When is the offsite?", 2 * DAY);
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    let knowledge = || {
        let kb = profile.knowledge();
        kb.read_if_exists("payments-release").unwrap().unwrap()
    };
    let log_path = profile.standin_log_path();
    let (log_before, kb_before) = (std::fs::read(&log_path).unwrap(), knowledge());
    let id = second.id.as_str();
    for (args, why) in [
        (vec!["queue", "answer", id], "give your answer with --text"),
        (
            vec!["queue", "answer", id, "--text", "Dana does."],
            "send it to the asker, save it to a topic, or both",
        ),
        (
            vec![
                "queue",
                "answer",
                id,
                "--text",
                "Dana does.",
                "--save-to",
                "billing",
            ],
            "the stand-in has no topic 'billing' (it has payments-release)",
        ),
    ] {
        let error = refused(home, &args);
        assert!(error.contains(why), "{args:?}: {error}");
    }
    assert_eq!(std::fs::read(&log_path).unwrap(), log_before);
    assert_eq!(knowledge(), kb_before);

    let id = first.id.as_str();
    let answer = "Dana approves it, by the Wednesday before.";
    let args = [
        "queue",
        "answer",
        id,
        "--text",
        answer,
        "--save-to",
        "Payments-Release",
    ];
    let day_before = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let said = standin(home, &args);
    assert_eq!(
        said,
        format!(
            "Saved your answer to the topic payments-release as an FAQ entry, in the knowledge \
             base topic payments-release: the stand-in answers from it from now on.\nThe \
             question {id} is done: it no longer waits for you.\n"
        )
    );
    let saved = knowledge();
    let faq = |day: &str| {
        format!(
            "{}\n\n## FAQ: Who approves the payments release?\n\n{answer}\n\nAnswered by Alice \
             Smith on {day}.\n",
            kb_before.trim_end()
        )
    };
    let day_after = chrono::Utc::now().format("%Y-%m-%d").to_string();
    assert!(
        saved == faq(&day_before) || saved == faq(&day_after),
        "{saved}"
    );
    let waiting = standin(home, &["queue"]);
    assert!(!waiting.contains(id), "{waiting}");
    assert!(waiting.contains(&second.id), "{waiting}");
    let log = standin(home, &["log"]);
    let in_log = "saved to the topic payments-release (knowledge base topic payments-release) \
                  as an FAQ entry";
    assert!(log.contains(in_log), "{log}");
    assert!(log.contains(&format!("\"{answer}\"")), "{log}");

    let error = refused(home, &args);
    assert!(error.contains("no longer waits for you"), "{error}");
}

/// `log` lists the questions in the stand-in's log, oldest first: each with its ID and when
/// it was asked, who asked, where, the question with its secrets redacted, the decision, its
/// rule and why, and the reply, or that a skip has none; `--json` prints them as JSON. The log
/// file holds no secret either. `--since` lists only the questions asked within it, and
/// refuses a time in a unit it doesn't know.
#[test]
fn log_lists_the_questions_with_secrets_redacted_and_since_filters_them() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let none = "profile 'alice': no questions in the stand-in's log\n";
    assert_eq!(standin(home, &["log"]), none);
    let token = format!("ghp_{}", "a1B2".repeat(9));
    let asked = format!("Is {token} still our deploy token?");
    let old = logged(home, "Sam Smith <sam@fabrikam.com>", &asked, 3 * DAY);
    let new = logged(
        home,
        "Alice Smith <alice@contoso.com>",
        "Note to self",
        3600,
    );

    let log = standin(home, &["log"]);
    let head = "profile 'alice': 2 questions in the stand-in's log\n";
    assert!(log.starts_with(head), "{log}");
    let at = |id: &str| log.find(id).unwrap();
    assert!(at(&old.id) < at(&new.id), "{log}");
    assert!(!log.contains(&token), "{log}");
    for part in [
        "  asker     Sam Smith (sam@fabrikam.com)\n",
        "  where     19:chat@thread.v2\n",
        "  question  \"Is [REDACTED:github-token] still our deploy token?\"\n",
        "  decision  take-message (rule 6)\n",
        "  asker     Alice Smith (alice@contoso.com)\n",
        "  decision  skip (rule 2)\n  reason    the asker is you\n",
        "  reply     none: the asker sees nothing\n",
    ] {
        assert!(log.contains(part), "{part:?} isn't in:\n{log}");
    }
    let file = std::fs::read_to_string(profile_dir(home).join("standin/log.jsonl")).unwrap();
    assert!(!file.contains(&token), "{file}");

    let recent = standin(home, &["log", "--since", "2d"]);
    let head = "profile 'alice': 1 question in the stand-in's log from the last 2d\n";
    assert!(recent.starts_with(head), "{recent}");
    assert!(recent.contains(&new.id), "{recent}");
    assert!(!recent.contains(&old.id), "{recent}");
    let listed = standin(home, &["log", "--since", "4d", "--json"]);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    let sam = json!({"id": "sam@fabrikam.com", "name": "Sam Smith"});
    assert_eq!(listed[0]["asker"], sam);
    assert_eq!(listed[0]["where"], json!("19:chat@thread.v2"));
    let question = "Is [REDACTED:github-token] still our deploy token?";
    assert_eq!(listed[0]["question"], json!(question));
    assert_eq!(listed[1]["decision"], json!("skip"));

    let error = refused(home, &["log", "--since", "2w"]);
    let why = "--since is a number and a unit (s, m, h or d), like 2d, not \"2w\"";
    assert!(error.contains(why), "{error}");
}

/// `retention <duration>` sets how long the stand-in's log keeps a question, in whole days
/// from 1 to 90, in standin.json, and `show` says so (30 days by default), with how long a
/// taken message waits in the queue; it refuses any other time, changing nothing. `log` leaves
/// out the questions older than that, but for the taken messages still waiting in the queue,
/// and the agent's pruning removes them from the log file.
#[test]
fn retention_sets_how_long_the_log_keeps_questions_and_older_ones_are_removed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let waits = "a taken message stays in the queue until you mark it done, for at most 90 days";
    let shown = standin(home, &["show"]);
    let default = format!("30 days, the default: {waits}\n");
    assert!(shown.contains(&row("retention", &default)), "{shown}");

    let said = standin(home, &["retention", "7d"]);
    let keeps = "profile 'alice': the stand-in's log keeps a question 7 days: ";
    let removes = "the agent removes older questions when it starts and once a day\n";
    assert_eq!(said, format!("{keeps}{waits}\n{removes}"));
    assert_eq!(config(home)["retention_days"], json!(7));
    let shown = standin(home, &["show"]);
    let set = format!("7 days: {waits}\n");
    assert!(shown.contains(&row("retention", &set)), "{shown}");
    let before = files(home);
    for bad in ["0d", "91d", "12h", "36h", "7", "a week"] {
        let error = refused(home, &["retention", bad]);
        let why = format!("a retention is whole days from 1d to 90d, like 30d, not {bad:?}");
        assert!(error.contains(&why), "{error}");
    }
    assert_eq!(files(home), before, "a refused retention changed something");

    let sam = "Sam Smith <sam@fabrikam.com>";
    let alice = "Alice Smith <alice@contoso.com>";
    let old = logged(home, alice, "Note to self", 8 * DAY);
    let waiting = logged(home, sam, "When is the offsite?", 8 * DAY);
    let answered = logged(home, sam, "Who approves the budget?", 8 * DAY);
    let new = logged(home, alice, "Another note to self", DAY);
    standin(home, &["queue", "done", answered.id.as_str()]);
    let log = standin(home, &["log"]);
    let head = "profile 'alice': 2 questions in the stand-in's log\n";
    assert!(log.starts_with(head), "{log}");
    assert!(log.contains(&waiting.id), "{log}");
    assert!(log.contains(&new.id), "{log}");
    assert!(!log.contains(&old.id), "{log}");

    let profile = proofkin::Profile::open_in(&home.join("profiles"), "alice").unwrap();
    assert_eq!(proofkin::standin::log::prune_now(&profile).unwrap(), 2);
    let file = std::fs::read_to_string(profile.standin_log_path()).unwrap();
    let kept: Vec<&str> = file.lines().collect();
    assert_eq!(kept.len(), 2, "{file}");
    assert!(kept[0].contains(&waiting.id), "{file}");
    assert!(kept[1].contains(&new.id), "{file}");
    assert_eq!(proofkin::standin::log::prune_now(&profile).unwrap(), 0);
}

/// `status-message on|off` turns setting the Teams status message while away on or off in
/// standin.json (off by default, and then left out of the file), and `show` says what it does
/// and how to turn it on; any other value is refused.
#[test]
fn status_message_on_and_off_change_standin_json_and_show_says_it() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let off = "off: your Teams status message is left as it is; to set it while you are away: \
               proofkin standin status-message on --profile alice\n";
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("status", off)), "{shown}");

    let on = "on: while you are away, it sets your Teams status message to \"Out until <date>. \
              My AI stand-in answers what it can.\" (just \"Out.\" when the end isn't known), \
              only when you have none, and clears it when you are back if it is still its own\n";
    let said = standin(home, &["status-message", "on"]);
    assert_eq!(said, format!("profile 'alice': status-message is {on}"));
    assert_eq!(config(home)["status_message"], json!(true));
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("status", on)), "{shown}");

    let said = standin(home, &["status-message", "off"]);
    let clears = "while it runs, the agent clears the status message it set within a minute, if \
                  it is still its own\n";
    assert_eq!(
        said,
        format!("profile 'alice': status-message is {off}{clears}")
    );
    assert_eq!(config(home).get("status_message"), None);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("status", off)), "{shown}");

    let error = refused(home, &["status-message", "auto"]);
    assert!(error.contains("'auto'"), "{error}");
    assert!(error.contains("possible values: on, off"), "{error}");
    assert_eq!(config(home).get("status_message"), None);
}

/// Teams replies are off by default, a dry run, and `show` says how to turn them on. `teams
/// replies on` is refused without a stand-in agent release that passed its evals, `--yes`
/// or not, and changes nothing; `off` goes back to the dry run, left out of standin.json.
#[test]
fn teams_replies_on_refuses_without_an_agent_release_and_off_goes_back_to_the_dry_run() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let off = "off: a dry run: it reads your Teams chats and decides, but posts nothing; to post \
               its replies: proofkin standin teams replies on --profile alice\n";
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("teams", off)), "{shown}");

    let file = profile_dir(home).join("standin.json");
    let before = std::fs::read(&file).ok();
    for args in [
        &["teams", "replies", "on"][..],
        &["teams", "replies", "on", "--yes"],
    ] {
        let error = refused(home, args);
        assert!(
            error.contains(
                "Teams replies need a stand-in agent release that passed its evals, and the \
                 stand-in has no agent: draft one from the stand-in template, evaluate it, \
                 release it and set it (proofkin standin agent <name> --profile alice)"
            ),
            "{error}"
        );
        assert_eq!(std::fs::read(&file).ok(), before, "{args:?}");
    }

    let said = standin(home, &["teams", "replies", "off"]);
    assert_eq!(said, format!("profile 'alice': teams replies are {off}"));
    assert_eq!(config(home).get("teams_replies"), None);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("teams", off)), "{shown}");
}

/// `channel list` and `show` give the watched channels: with their IDs, or saying which
/// weren't looked up yet, and that the agent reads those looked up while the owner is away.
/// `channel remove` stops watching one by its names (whatever their case) or IDs, keeping the
/// other and its fields, and refuses one the stand-in doesn't watch, changing nothing.
#[test]
fn channel_list_and_remove_change_standin_json_and_show_lists_the_channels() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let none = "profile 'alice': the stand-in watches no Teams channels; to add one: proofkin \
                standin channel add <team> <channel> --profile alice\n";
    assert_eq!(standin(home, &["channel", "list"]), none);
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("channels", "none\n")), "{shown}");

    let team = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    let releases = "19:releases0a1b2c@thread.tacv2";
    let file = json!({
        "enabled": true,
        "channels": [
            {"team": "Payments", "team_id": team, "channel": "Releases", "channel_id": releases},
            {"team": "Platform", "channel": "General", "note": "written by hand"}
        ]
    });
    std::fs::create_dir_all(profile_dir(home)).unwrap();
    let text = serde_json::to_string_pretty(&file).unwrap();
    std::fs::write(profile_dir(home).join("standin.json"), text).unwrap();

    let listed = [
        "profile 'alice': the stand-in watches 2 Teams channels for @mentions of you; the agent \
         reads those looked up while you are away\n"
            .to_owned(),
        format!("  Payments / Releases: team {team}, channel {releases}\n"),
        "  Platform / General: not looked up yet; to look it up: proofkin standin channel add \
         \"Platform\" \"General\" --profile alice\n"
            .to_owned(),
    ]
    .concat();
    assert_eq!(standin(home, &["channel", "list"]), listed);
    let shown = standin(home, &["show"]);
    let channels = "Payments / Releases, Platform / General (not looked up yet); the agent \
                    reads those looked up while you are away\n";
    assert!(shown.contains(&row("channels", channels)), "{shown}");

    let out = standin(home, &["channel", "remove", "payments", "RELEASES"]);
    assert_eq!(
        out,
        "profile 'alice': the stand-in no longer watches Payments / Releases\n"
    );
    let mut expected = file;
    let kept = expected["channels"][1].clone();
    expected["channels"] = json!([kept]);
    assert_eq!(config(home), expected);

    let error = refused(home, &["channel", "remove", "Payments", "Releases"]);
    let gone = "the stand-in watches no channel \"Releases\" of the team \"Payments\" (see \
                proofkin standin channel list)";
    assert!(error.contains(gone), "{error}");
    assert_eq!(config(home), expected);

    standin(home, &["channel", "remove", "Platform", "General"]);
    assert_eq!(config(home).get("channels"), None);
    assert_eq!(standin(home, &["channel", "list"]), none);
}

/// `channel add` looks the channel up through Work IQ, so without a Work IQ sign-in it
/// refuses, saying how to sign in, and changes nothing.
#[test]
fn channel_add_needs_a_work_iq_sign_in_and_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let error = refused(home, &["channel", "add", "Payments", "Releases"]);
    let sign_in = "Work IQ is not signed in for profile 'alice'; run: proofkin auth login workiq \
                   --profile alice";
    assert!(error.contains(sign_in), "{error}");
    assert!(
        !profile_dir(home).join("standin.json").exists(),
        "channel add wrote standin.json"
    );
}

/// `show` says which removed topics left which places: once `topic remove` removes budget,
/// each listed chat, team and channel whose pick named it says that budget left it, a chat
/// left with no topic that it only takes messages, and a channel answering from its team's
/// topics, or a place answering from all of them, says nothing of it.
#[test]
fn show_says_which_places_a_removed_topic_left() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    with_topics_to_offer(home);
    for (name, knowledge) in [
        ("payments-release", "payments-release"),
        ("onboarding", "onboarding"),
        ("budget", "team-practices"),
    ] {
        standin(home, &topic_add(name, name, &["--knowledge", knowledge]));
    }
    let team = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    let mut file = config(home);
    file["chats"] = json!([
        { "id": "19:design@thread.v2", "name": "Design review", "topics": ["budget"] },
        { "id": "19:lunch@thread.v2", "name": "Lunch" }
    ]);
    file["teams"] = json!([{ "id": team, "name": "Payments", "topics": ["onboarding", "budget"] }]);
    let channel = |name: &str, id: &str| json!({ "team": "Payments", "team_id": team, "channel": name, "channel_id": id });
    let mut releases = channel("Releases", "19:releases@thread.tacv2");
    releases["topics"] = json!(["budget", "payments-release"]);
    file["channels"] = json!([releases, channel("General", "19:general@thread.tacv2")]);
    let path = profile_dir(home).join("standin.json");
    std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();

    standin(home, &["topic", "remove", "Budget"]);
    let shown = standin(home, &["show"]);
    let left = "(budget left it when it was removed from the stand-in)";
    for place in [
        format!(
            "Design review (group chat): when you're mentioned, while you're away; answers from \
             no topic, so it only takes messages {left}; Lunch (group chat): when you're \
             mentioned, while you're away\n"
        ),
        format!(
            "Payments: when you're mentioned, while you're away; answers from onboarding {left}\n"
        ),
        format!("Payments / Releases (answers from payments-release {left}), Payments / General;"),
    ] {
        assert!(shown.contains(&place), "{place:?} isn't in:\n{shown}");
    }
    assert_eq!(shown.matches("budget left it").count(), 3, "{shown}");
    let saved = config(home);
    assert_eq!(saved["chats"][0]["topics"], json!([]));
    assert_eq!(saved["chats"][0]["removed_topics"], json!(["budget"]));
    assert_eq!(saved["channels"][1].get("removed_topics"), None, "{saved}");
}

/// `topic set --tone/--style` sets the tone the stand-in writes a topic's replies in, with a
/// style note, and `place set` those of a listed chat, team or channel, by its name in any
/// case, with what the place does with the reaction it picks for a question that mentions
/// alice: each changes only what it is given, `default` and "" take them off, and `topic
/// list` and `place list` show them. They refuse a style note of two lines or over 300
/// characters, a place alice hasn't listed, a tone or a reaction setting they don't know (a
/// negative reaction among them) and nothing to set, changing nothing.
#[test]
fn topic_and_place_set_the_tone_of_replies_and_reactions_and_list_them() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ready_to_ask(home);
    let team = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    let mut file = config(home);
    file["chats"] = json!([{ "id": "19:design@thread.v2", "name": "Design review" }]);
    file["teams"] = json!([{ "id": team, "name": "Payments" }]);
    file["channels"] = json!([{
        "team": "Payments", "team_id": team, "channel": "Releases",
        "channel_id": "19:releases@thread.tacv2",
    }]);
    let path = profile_dir(home).join("standin.json");
    std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();

    let note = "Use dates, not weekdays";
    let topic = ["topic", "set", "payments-release"];
    standin(
        home,
        &[&topic[..], &["--tone", "brief", "--style", note]].concat(),
    );
    let saved = config(home);
    assert_eq!(saved["topics"][0]["tone"], "brief");
    assert_eq!(saved["topics"][0]["style"], note);
    let listed = standin(home, &["topic", "list"]);
    assert!(
        listed.contains(&format!("brief; style note: {note:?}")),
        "{listed}"
    );

    standin(
        home,
        &[
            "place",
            "set",
            "--chat",
            "design review",
            "--tone",
            "friendly",
        ],
    );
    standin(
        home,
        &[
            "place",
            "set",
            "--team",
            "Payments",
            "--reactions",
            "suggest",
        ],
    );
    let releases = [
        "place",
        "set",
        "--team",
        "payments",
        "--channel",
        "Releases",
    ];
    let dated = "Name the release by its date";
    standin(
        home,
        &[&releases[..], &["--reactions", "react", "--style", dated]].concat(),
    );
    let saved = config(home);
    assert_eq!(saved["chats"][0]["tone"], "friendly");
    assert_eq!(
        saved["chats"][0].get("reactions"),
        None,
        "only what it is given"
    );
    assert_eq!(saved["teams"][0]["reactions"], "suggest");
    assert_eq!(saved["channels"][0]["reactions"], "react");
    assert_eq!(saved["channels"][0]["style"], dated);
    let places = standin(home, &["place", "list"]);
    for shown in [
        "Design review (group chat): when you're mentioned, while you're away; tone friendly",
        "Payments: when you're mentioned, while you're away; reactions: suggest one to you",
        &format!("tone professional; style note: {dated:?}; reactions: react automatically"),
        "never a negative one",
    ] {
        assert!(places.contains(shown), "{shown:?} isn't in:\n{places}");
    }

    let off = ["--tone", "default", "--style", ""];
    standin(
        home,
        &[&["place", "set", "--chat", "Design review"][..], &off].concat(),
    );
    standin(home, &[&topic[..], &off].concat());
    let saved = config(home);
    assert_eq!(saved["chats"][0].get("tone"), None, "{saved}");
    assert_eq!(saved["topics"][0].get("tone"), None, "{saved}");
    assert_eq!(saved["topics"][0].get("style"), None, "{saved}");

    let before = config(home);
    let long = "x".repeat(301);
    let chat = ["place", "set", "--chat", "Design review"];
    let cases: [(Vec<&str>, &str); 6] = [
        (
            vec!["place", "set", "--chat", "Lunch", "--tone", "brief"],
            "\"Lunch\" where the stand-in listens",
        ),
        (
            [&chat[..], &["--style", "one\ntwo"]].concat(),
            "a style note is one line of text",
        ),
        (
            [&topic[..], &["--style", long.as_str()]].concat(),
            "a style note has at most 300 characters, not 301",
        ),
        (
            [&chat[..], &["--reactions", "thumbs-down"]].concat(),
            "invalid value 'thumbs-down'",
        ),
        (
            [&chat[..], &["--tone", "sarcastic"]].concat(),
            "invalid value 'sarcastic'",
        ),
        (
            chat.to_vec(),
            "give --tone TONE, --style NOTE, --reactions SETTING",
        ),
    ];
    for (args, why) in cases {
        let error = refused(home, &args);
        assert!(error.contains(why), "{args:?}: {error}");
        assert_eq!(config(home), before, "{args:?} changed standin.json");
    }
}

/// `digest` prints the digest of alice's time away: with none yet, that there is none and how
/// to see the last days; with `--since`, the questions of that time counted by decision and
/// the taken messages that still wait in the queue, oldest first, each with who asked and the
/// gist of the question with its secrets redacted, but not a skipped question or one marked
/// done; while she is away with the stand-in on, her time away so far. `digest daily on|off`
/// turns the daily digest on or off in standin.json (left out when off), and `show` says when
/// digests go and that without sign-off notices they are in the web UI only. It refuses
/// `daily` without on or off, `daily` with `--since`, and a `--since` it can't read.
#[test]
fn digest_prints_the_time_away_and_daily_on_and_off_change_standin_json() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    signed_in_as(home, "Alice Smith");
    let none = "Alice Smith's stand-in: no time away yet: the digest covers one once the stand-in \
                is on and you are away; for the last 7 days: proofkin standin digest --since 7d \
                --profile alice\n";
    assert_eq!(standin(home, &["digest"]), none);

    let sam = "Sam Smith <sam@fabrikam.com>";
    let alice = "Alice Smith <alice@contoso.com>";
    let token = format!("ghp_{}", "a1B2".repeat(9));
    let older = logged(home, sam, &format!("Is {token} our deploy token?"), 3 * DAY);
    let done = logged(home, sam, "Who approves the budget?", 2 * DAY);
    let newer = logged(home, sam, "When is the offsite?", DAY);
    let skipped = logged(home, alice, "Note to self: book the room", 3600);
    let gone = logged(home, sam, "Is the old plan still on?", 5 * DAY);
    standin(home, &["queue", "done", done.id.as_str()]);

    let digest = standin(home, &["digest", "--since", "4d"]);
    let head = "Alice Smith's stand-in: the digest from ";
    assert!(digest.starts_with(head), "{digest}");
    for part in [
        "\n  4 questions: 0 answered, 3 messages taken, 1 skipped\n",
        "\n  2 messages wait for you in the queue\n",
        "\nwaiting for you (once you have answered one: proofkin standin queue done <id> \
         --profile alice):\n",
        "  Sam Smith (sam@fabrikam.com)\n    \"Is [REDACTED:github-token] our deploy token?\"\n",
        "  Sam Smith (sam@fabrikam.com)\n    \"When is the offsite?\"\n",
        "\nit covers the last 4d\n",
    ] {
        assert!(digest.contains(part), "{part:?} isn't in:\n{digest}");
    }
    let at = |id: &str| digest.find(id);
    assert!(at(&older.id).unwrap() < at(&newer.id).unwrap(), "{digest}");
    for left_out in [&done.id, &skipped.id, &gone.id] {
        assert_eq!(at(left_out), None, "{left_out} is in:\n{digest}");
    }
    assert!(!digest.contains(&token), "{digest}");
    let error = refused(home, &["digest", "--since", "2w"]);
    let why = "--since is a number and a unit (s, m, h or d), like 2d, not \"2w\"";
    assert!(error.contains(why), "{error}");

    standin(home, &["on"]);
    standin(home, &["away", "on"]);
    let away = standin(home, &["digest"]);
    assert!(away.starts_with(head), "{away}");
    assert!(
        away.ends_with("\nyou are away: it covers your time away so far\n"),
        "{away}"
    );

    let web_only = "the digest of your time away is in the web UI and proofkin standin digest \
                    only, as no sign-off notices are set (proofkin workiq notices mail|teams)";
    let off = format!(
        "when you are back, {web_only}; to also get one each morning while you are away: \
         proofkin standin digest daily on --profile alice"
    );
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("digest", &off)), "{shown}");
    let on = format!(
        "daily: when you are back, and each morning at the start of your working hours while \
         you are away, {web_only}"
    );
    let said = standin(home, &["digest", "daily", "on"]);
    assert_eq!(said, format!("profile 'alice': digest is {on}\n"));
    assert_eq!(config(home)["digest_daily"], json!(true));
    let shown = standin(home, &["show"]);
    assert!(shown.contains(&row("digest", &on)), "{shown}");
    let said = standin(home, &["digest", "daily", "off"]);
    assert_eq!(said, format!("profile 'alice': digest is {off}\n"));
    assert_eq!(config(home).get("digest_daily"), None);

    let before = files(home);
    let error = refused(home, &["digest", "daily"]);
    assert!(error.contains("<STATE>"), "{error}");
    let error = refused(home, &["digest", "daily", "on", "--since", "2d"]);
    assert!(error.contains("cannot be used with"), "{error}");
    assert_eq!(
        files(home),
        before,
        "a refused digest command changed something"
    );
}
