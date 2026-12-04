//! `proofkin standin`: the stand-in's configuration in the profile's `standin.json`, and the
//! commands that change it and show it, run as the binary against a profiles home of their
//! own. Nothing answers yet.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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
/// doesn't know (never, channels, status_message, and ones inside audience, escalation and
/// limits) and the topics. With topics, on and away on, the stand-in would be active now.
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
            "mcp": [],
            "mode": "answer"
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
