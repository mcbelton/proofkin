//! The Inbox (#2192) for its owner: `proofkin inbox` (src/main/inbox.rs) and the web UI's API
//! (src/ui/inbox.rs), on requests kept in a profile as the Inbox's sources and triage keep
//! them. Only the owner's handlers act on a request (#2188), and here only at her word; she
//! configures them with `proofkin inbox action` and the API.

use std::collections::BTreeMap;
use std::path::Path;

use proofkin::inbox::actions::{
    ActionKind, ActionPolicy, AutoWhen, Budget, Follow, FollowStatus, Followed, Follows, Handler,
    Handlers, Mode, Policy, Run, Runs, SignedOff, Status, Until, Where, assigned_work, builtin,
    standing,
};
use proofkin::inbox::triage::status::TriageStatus;
use proofkin::inbox::{
    Arrived, Item, RepoChange, Requests, Sender, Source, State, Triage, Verdict, repos,
};
use proofkin::mcp::McpServer;
use proofkin::profile::{WorkIqAccount, WorkIqConnection};
use proofkin::pulls::peer_approve::AutoApprove;
use proofkin::repo_account::{Connected, RepoAccount, RepoAccounts, RepoRef};
use proofkin::ui::{self, UiInfo};
use proofkin::{Access, Agent, AgentConfig, Network, Profile, Provider, SecretKey};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const WIDGETS: &str = "github.com/contoso-labs/widgets";
const WIDGETS_PR: &str = "https://github.com/contoso-labs/widgets/pull/12";
/// A link a mail can carry that is never shown as a link.
const SCRIPT_LINK: &str = "javascript:alert(1)";
/// A subject that would clear a terminal.
const CLEARING: &str = "Budget \u{1b}[2J question";
/// An hour, in seconds.
const HOUR: u64 = 60 * 60;

fn widgets() -> RepoRef {
    RepoRef {
        host: "github.com".into(),
        slug: "contoso-labs/widgets".into(),
    }
}

/// The requests seeded in an Inbox: one waiting for the owner, one not triaged yet, and one
/// for her information.
struct Seeded {
    waiting: String,
    new: String,
    fyi: String,
}

/// Connects github.com/contoso-labs/widgets to `profile` and turns it on for the Inbox, and
/// keeps three requests in its Inbox: Ada's review request in Teams, triaged act; Ben's mail
/// with a script link and a subject that would clear a terminal, not triaged; and a GitHub
/// notification triaged fyi.
fn seed(profile: &Profile) -> Seeded {
    let accounts = RepoAccounts {
        accounts: vec![Connected {
            repo: widgets(),
            account: RepoAccount::GhAuth {
                user: "alice".into(),
            },
        }],
    };
    std::fs::create_dir_all(&profile.dir).unwrap();
    std::fs::write(
        RepoAccounts::path(&profile.dir),
        serde_json::to_string(&accounts).unwrap(),
    )
    .unwrap();
    let on = RepoChange {
        on: Some(true),
        ..RepoChange::default()
    };
    repos::set(profile, &widgets(), on).unwrap();
    let now = proofkin::runs::unix_now();
    let item = |source, id: &str, name: &str, link: &str, subject: &str, ago: u64| {
        let arrived = Arrived {
            id: id.into(),
            at: now - ago,
            sender: Sender {
                id: format!("{}@contoso.com", name.to_lowercase()),
                name: name.into(),
            },
            place: "19:widgets@thread.v2".into(),
            link: Some(link.into()),
            subject: subject.into(),
            text: format!("{name} writes\nabout {subject}"),
            ..Arrived::default()
        };
        Item::keep(source, arrived, now - ago)
    };
    let triage = |verdict, summary: &str| Triage {
        verdict,
        kind: None,
        repo: Some(WIDGETS.into()),
        missing: vec!["which branch".into()],
        confidence: 70,
        summary: summary.into(),
        why: "Ada asks Alice by name".into(),
        at: now,
        model: Some("copilot/test-model".into()),
        revision: 0,
    };
    Requests::update(profile, |requests| {
        let review = item(Source::Teams, "t1", "Ada", WIDGETS_PR, "Review?", 600);
        let waiting = requests.add(review).id().to_owned();
        requests.record_triage(&waiting, triage(Verdict::Act, "Ada asks for a review"))?;
        let mail = item(Source::Mail, "m1", "Ben", SCRIPT_LINK, CLEARING, 300);
        let new = requests.add(mail).id().to_owned();
        let note = item(
            Source::Github,
            "g1",
            "Cy",
            "https://github.com/contoso-labs/widgets/issues/3",
            "Release notes",
            900,
        );
        let fyi = requests.add(note).id().to_owned();
        requests.record_triage(&fyi, triage(Verdict::Fyi, "The release moved"))?;
        Ok(Seeded { waiting, new, fyi })
    })
    .unwrap()
}

/// Runs `proofkin inbox ARGS --profile PROFILE` with `home` as Proofkin's home: its exit
/// status, its output and its errors.
fn inbox(home: &Path, profile: &str, args: &[&str]) -> (bool, String, String) {
    inbox_with(home, profile, args, &[])
}

/// [`inbox`], with the environment variables `env`: no other variable forbids automatic
/// approvals.
fn inbox_with(
    home: &Path,
    profile: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> (bool, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .arg("inbox")
        .args(args)
        .args(["--profile", profile])
        .env("PROOFKIN_HOME", home)
        .env_remove("PROOFKIN_APPROVE_AUTO")
        .env_remove("P2PAGENTS_APPROVE_AUTO")
        .env_remove("PROOFKIN_MANAGED_SETTINGS")
        .env_remove("P2PAGENTS_MANAGED_SETTINGS")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// [`inbox`], which must succeed: its output.
fn ok(home: &Path, profile: &str, args: &[&str]) -> String {
    let (success, out, err) = inbox(home, profile, args);
    assert!(success, "inbox {args:?}: {err}");
    out
}

/// `proofkin inbox list` lists the owner's requests, those waiting for her first, each with
/// its state, what triage said, where it was last asked and what it is about, never a control
/// character; `show` adds each place with its https link (never a script link), the triage's
/// why and the owner's grade, and the messages. `ignore` hides a request from the list but not
/// from `--all`, `unignore` puts it back as its triage left it and refuses one not ignored
/// (#2669), and `retriage` has it triaged again. `digest` shows the digest as it would go
/// now, and turns it off. `repo set` changes a connected repository's Inbox settings, which
/// `repo list` shows, and refuses one not connected. A digital worker has no Inbox: each
/// command refuses it.
#[test]
fn the_inbox_commands_list_show_ignore_retriage_the_digest_and_repository_settings() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let profile = Profile::open_in(&profiles, "alice").unwrap();
    let seeded = seed(&profile);
    let home = home.path();

    let listed = ok(home, "alice", &["list"]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 3, "{listed}");
    assert!(lines[0].starts_with(&seeded.waiting), "{listed}");
    assert!(lines[0].contains("waiting"), "{listed}");
    assert!(lines[0].contains(&format!("act in {WIDGETS}")), "{listed}");
    assert!(lines[0].contains("Teams: a group chat "), "{listed}");
    assert!(
        !lines[0].contains("19:widgets"),
        "never the chat's ID: {listed}"
    );
    assert!(lines[0].ends_with("Ada asks for a review"), "{listed}");
    assert!(lines[1].starts_with(&seeded.new), "{listed}");
    assert!(lines[1].contains("not triaged"), "{listed}");
    assert!(lines[1].ends_with("Budget [2J question"), "{listed}");
    assert!(lines[2].starts_with(&seeded.fyi), "{listed}");
    assert!(!listed.contains('\u{1b}'), "{listed}");

    let shown = ok(home, "alice", &["show", &seeded.waiting]);
    assert!(
        shown.starts_with(&format!(
            "request {}: waiting for you (revision 0)\n",
            seeded.waiting
        )),
        "{shown}"
    );
    assert!(shown.contains(WIDGETS_PR), "{shown}");
    assert!(
        shown.contains(&format!(
            "triage: act in {WIDGETS}, 70% sure (by copilot/test-model"
        )),
        "{shown}"
    );
    assert!(shown.contains("  why: Ada asks Alice by name\n"), "{shown}");
    assert!(shown.contains("  missing: which branch\n"), "{shown}");
    assert!(shown.contains("  your grade: not yet\n"), "{shown}");
    assert!(
        shown.contains("    | Ada writes\n    | about Review?\n"),
        "{shown}"
    );
    let mail = ok(home, "alice", &["show", &seeded.new]);
    assert!(
        !mail.contains('\u{1b}') && !mail.contains("javascript"),
        "{mail}"
    );
    let json: Value =
        serde_json::from_str(&ok(home, "alice", &["show", &seeded.new, "--json"])).unwrap();
    assert_eq!(json["places"][0]["link"], Value::Null);
    assert_eq!(json["items"][0]["subject"], CLEARING);
    let (found, _, err) = inbox(home, "alice", &["show", "nope0000"]);
    assert!(!found && err.contains("there is no request"), "{err}");

    let digest = ok(home, "alice", &["digest"]);
    assert!(
        digest.contains("profile 'alice': daily: each morning from 8:00"),
        "{digest}"
    );
    assert!(digest.contains("no sign-off notices are set"), "{digest}");
    assert!(digest.contains("1 request waits for you"), "{digest}");
    assert!(
        digest.contains(&format!("- {}: Ada asks for a review", seeded.waiting)),
        "{digest}"
    );
    let off = ok(home, "alice", &["digest", "--daily", "off"]);
    assert!(off.contains("off: no daily digest is made"), "{off}");

    let ignored = ok(home, "alice", &["ignore", &seeded.waiting]);
    assert!(ignored.contains("is ignored"), "{ignored}");
    assert!(!ok(home, "alice", &["list"]).contains(&seeded.waiting));
    let all = ok(home, "alice", &["list", "--all"]);
    assert!(
        all.lines().last().unwrap().starts_with(&seeded.waiting),
        "{all}"
    );
    let only: Value = serde_json::from_str(&ok(
        home,
        "alice",
        &["list", "--state", "ignored", "--json"],
    ))
    .unwrap();
    assert_eq!(only["requests"].as_array().unwrap().len(), 1, "{only}");
    assert_eq!(only["requests"][0]["state"], "ignored");
    let unignored = ok(home, "alice", &["unignore", &seeded.waiting]);
    let line = format!("request {} is no longer ignored: waiting", seeded.waiting);
    assert_eq!(unignored.trim(), line);
    let (refused, _, err) = inbox(home, "alice", &["unignore", &seeded.waiting]);
    assert!(!refused && err.contains("isn't ignored"), "{err}");
    ok(home, "alice", &["retriage", &seeded.waiting]);
    let requests = Requests::load(&profile).unwrap();
    let request = requests.get(&seeded.waiting).unwrap();
    assert_eq!((request.state, &request.triage), (State::New, &None));

    let set = ok(
        home,
        "alice",
        &[
            "repo",
            "set",
            WIDGETS,
            "--description",
            "The widget service",
            "--keyword",
            "widget",
            "--channel",
            "Widgets/General",
            "--work",
        ],
    );
    let line = format!(
        "{WIDGETS}: on; a work repository; \"The widget service\"; work items: issues of \
         contoso-labs/widgets (its own); Teams channels: Widgets/General; keywords: widget"
    );
    let line = format!("{line}; merges and sign-offs: the boss's setting");
    assert_eq!(set.trim(), format!("profile 'alice': {line}"));
    assert_eq!(ok(home, "alice", &["repo", "list"]).trim(), line);
    let (refused, _, err) = inbox(
        home,
        "alice",
        &["repo", "set", "github.com/contoso-labs/gadgets", "--on"],
    );
    assert!(
        !refused && err.contains("isn't a connected repository"),
        "{err}"
    );

    let mut helper = Profile::open_in(&profiles, "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    for args in [
        &["list"][..],
        &["show", &seeded.waiting],
        &["ignore", &seeded.waiting],
        &["digest"],
        &["repo", "set", WIDGETS, "--off"],
    ] {
        let (allowed, _, err) = inbox(home, "helper", args);
        assert!(!allowed, "{args:?}");
        assert!(err.contains("is a digital worker of 'alice'"), "{err}");
    }
}

/// `--merge owner` and `--delegate off` (#4620) save on a project and on a repository,
/// connected or not, and the commands that show them show it; what is left out stays as it is,
/// and `default` goes back to the boss's setting.
#[test]
fn a_projects_and_a_repositorys_commands_save_and_show_what_stays_with_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    seed(&profile);
    let home = home.path();
    let project = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .arg("project")
            .args(args)
            .args(["--profile", "alice"])
            .env("PROOFKIN_HOME", home)
            .output()
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "project {args:?}: {err}");
        String::from_utf8(out.stdout).unwrap()
    };
    const UNSET: &str = "; merges and sign-offs: the boss's setting";
    const MERGES: &str = "merges: owner; sign-offs: the boss's setting";
    const BOTH: &str = "merges: owner; sign-offs: owner";

    let create = ["create", "shop", "--repo", "acme/web"];
    assert!(project(&create).trim().ends_with(UNSET));
    let merges = project(&[&create[..], &["--merge", "owner"]].concat());
    assert!(merges.trim().ends_with(MERGES), "{merges}");
    let both = project(&[&create[..], &["--delegate", "off"]].concat());
    assert!(both.trim().ends_with(BOTH), "{both}");
    assert!(project(&create).trim().ends_with(BOTH), "replaced");
    assert!(project(&["list"]).trim().ends_with(BOTH));
    let back = ["--merge", "default", "--delegate", "default"];
    project(&[&create[..], &back].concat());
    assert!(project(&["list"]).trim().ends_with(UNSET));

    let set =
        |repo: &str, args: &[&str]| ok(home, "alice", &[&["repo", "set", repo], args].concat());
    let merges = set(WIDGETS, &["--merge", "owner"]);
    assert_eq!(
        merges.trim(),
        format!("profile 'alice': {WIDGETS}: {MERGES}")
    );
    let with_inbox = set(WIDGETS, &["--off", "--delegate", "off"]);
    assert!(with_inbox.contains(": off; "), "{with_inbox}");
    assert!(with_inbox.trim().ends_with(BOTH), "{with_inbox}");
    // The Inbox's other settings leave it as it is.
    assert!(set(WIDGETS, &["--on"]).trim().ends_with(BOTH));
    let other = set("acme.ghe.com/acme/web", &["--delegate", "off"]);
    assert!(
        other.contains("no connected or linked repository"),
        "{other}"
    );
    let listed = ok(home, "alice", &["repo", "list"]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 2, "{listed}");
    assert!(lines[0].ends_with(BOTH), "{listed}");
    assert_eq!(
        lines[1],
        "acme.ghe.com/acme/web: not connected; merges: the boss's setting; sign-offs: owner"
    );
    let json = || -> Value {
        serde_json::from_str(&ok(home, "alice", &["repo", "list", "--json"])).unwrap()
    };
    let shown = json();
    let owner = json!({ "merge": "owner", "delegate": "off" });
    assert_eq!(
        (&shown[0]["name"], &shown[0]["keeps"]),
        (&json!(WIDGETS), &owner)
    );
    assert_eq!(shown[1]["name"], "acme.ghe.com/acme/web");
    assert_eq!(shown[1]["connected"], false);
    assert_eq!(
        shown[1]["keeps"],
        json!({ "merge": "default", "delegate": "off" })
    );
    set("acme.ghe.com/acme/web", &["--delegate", "default"]);
    assert_eq!(json().as_array().unwrap().len(), 1, "nothing left to show");

    std::fs::write(profile.dir.join("repo-settings.json"), "{").unwrap();
    let listed = ok(home, "alice", &["repo", "list"]);
    assert!(listed.contains("couldn't be read"), "{listed}");
    assert_eq!(json()[0]["keeps"], Value::Null);
}

/// What Alice's review handler covers, for triage.
const REVIEW_ABOUT: &str = "Someone asks Alice to review a pull request";

/// Gives `profile` its skill `release-notes`, and its MCP servers `tickets`, which lets tasks
/// call `get_ticket` and `search_tickets`, and `workiq`, in its folder `app` under `home`.
fn give_tools(profile: &Profile, home: &Path) {
    let notes = "---\ndescription: Write release notes\n---\nKeep them short.\n";
    profile.skills().add("release-notes", notes).unwrap();
    let folder = home.join("app");
    std::fs::create_dir_all(&folder).unwrap();
    profile
        .update_shares(|shares| {
            shares.add("app", &folder, Access::ReadOnly)?;
            let mut tickets = McpServer::local("tickets-mcp", Vec::new());
            tickets.tools = vec!["get_ticket".into(), "search_tickets".into()];
            shares.add_mcp("app", "tickets", tickets)?;
            shares.add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
        })
        .unwrap();
}

/// `handlers` as `proofkin inbox action` shows them, after the line `head`.
fn listed(head: &str, handlers: &[&Handler]) -> String {
    let builtins = builtin::all();
    let shown: String = handlers.iter().map(|h| h.describe(&builtins)).collect();
    format!("{head}\n{shown}")
}

/// `proofkin inbox action add deploy --about Deploys` and `more`.
fn deploy<'a>(more: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["action", "add", "deploy", "--about", "Deploys"];
    args.extend_from_slice(more);
    args
}

/// `proofkin inbox action add` adds a handler with each setting the web UI's form has: its kind
/// and what it covers, on or off, instructions, skills and read-only MCP tools, the actions with
/// their policies (approving at ask unless given), when auto acts, a follow (until a built-in
/// condition or one of the owner's own, every so many minutes, for so many hours and runs) and
/// its budget. `list` shows each handler with its kind and what it covers, its actions and
/// policies (each repository's own in brackets) and the rest, and `--json` answers as the API
/// does. `set` changes only what it is given: opting a repository in to approving on its own,
/// named as connected or by its URL in any case, prints once that the organization may require
/// a human reviewer, as adding a handler opted in does; `--action` changes only the actions it
/// names, and `--no-action` takes one away or a repository's own policy; a new condition keeps
/// the follow's bounds, and a bound its condition; `--no-skills`, `--no-mcp` and `--no-follow`
/// clear them. While automatic approvals are forbidden, `list` says approving on its own asks
/// instead. `remove` removes a handler by its kind, in any case.
#[test]
fn the_inbox_action_commands_add_list_change_and_remove_handlers() {
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&root.path().join("profiles"), "alice").unwrap();
    seed(&profile);
    give_tools(&profile, root.path());
    let home = root.path();
    let kept = || Handlers::load(&profile).unwrap().handlers;

    let none = ok(home, "alice", &["action", "list"]);
    assert_eq!(
        none,
        "profile 'alice' has no Inbox handlers: each request that needs action waits for you; \
         add one with: proofkin inbox action add <kind> --about \"<what it covers>\" --action \
         <action> --profile alice\n"
    );

    let instructions = "Look at the tests first.\nSay what is missing.";
    let added = ok(
        home,
        "alice",
        &[
            "action",
            "add",
            "review",
            "--about",
            REVIEW_ABOUT,
            "--instructions",
            instructions,
            "--skills",
            "release-notes",
            "--mcp",
            "tickets=get_ticket",
            "--action",
            "review",
            "--action",
            "approve",
            "--auto",
            "always",
            "--until",
            "pull-request-approved",
            "--every-mins",
            "10",
            "--max-runs",
            "5",
            "--model-calls-per-day",
            "20",
        ],
    );
    let mut review = Handler {
        instructions: instructions.into(),
        skills: vec!["release-notes".into()],
        mcp: BTreeMap::from([("tickets".to_owned(), vec!["get_ticket".to_owned()])]),
        actions: BTreeMap::from([
            (ActionKind::Review, ActionPolicy::of(Policy::Practice)),
            (ActionKind::Approve, ActionPolicy::of(Policy::Ask)),
        ]),
        auto: AutoWhen::Always,
        follow: Some(Follow {
            every_mins: 10,
            max_runs: 5,
            ..Follow::new(Until::PullRequestApproved)
        }),
        budget: Budget {
            model_calls_per_day: 20,
            ..Budget::default()
        },
        ..Handler::new("review", REVIEW_ABOUT)
    };
    assert_eq!(kept(), [review.clone()]);
    let head = "profile 'alice': added the handler 'review'";
    assert_eq!(added, listed(head, &[&review]));
    let actions = "  actions      review: practice; approve: ask\n";
    assert!(added.contains(actions), "{added}");
    let first_line = "  instructions Look at the tests first.…\n";
    assert!(added.contains(first_line), "{added}");

    let about = "Someone asks when a release ships";
    ok(
        home,
        "alice",
        &[
            "action",
            "add",
            "release",
            "--about",
            about,
            "--off",
            "--action",
            "reply=ask",
            "--until-condition",
            "the release date is posted",
            "--for-hours",
            "48",
            "--looks-per-day",
            "100",
        ],
    );
    let mut release = Handler {
        on: false,
        actions: BTreeMap::from([(ActionKind::Reply, ActionPolicy::of(Policy::Ask))]),
        follow: Some(Follow {
            for_hours: 48,
            ..Follow::new(Until::Custom("the release date is posted".into()))
        }),
        budget: Budget {
            looks_per_day: 100,
            ..Budget::default()
        },
        ..Handler::new("release", about)
    };
    assert_eq!(kept(), [review.clone(), release.clone()]);
    let both = ok(home, "alice", &["action", "list"]);
    let head = "profile 'alice': 2 Inbox handlers";
    assert_eq!(both, listed(head, &[&review, &release]));

    // Opting widgets in to approving on its own says, once, that a human reviewer may be needed;
    // the other actions stay as they were.
    let opt_in = format!("approve@{WIDGETS}=auto");
    let opted = ok(
        home,
        "alice",
        &["action", "set", "review", "--action", &opt_in],
    );
    let approve = ActionPolicy {
        policy: Policy::Ask,
        repos: BTreeMap::from([(WIDGETS.to_owned(), Policy::Auto)]),
    };
    review.actions.insert(ActionKind::Approve, approve);
    assert_eq!(kept(), [review.clone(), release.clone()]);
    let changed = listed("profile 'alice': changed the handler 'review'", &[&review]);
    let notice = format!(
        "The handler review now approves pull requests on its own, in your name, in {WIDGETS} \
         (always). Your organization may require a human reviewer, and an automatic approval \
         isn't one: check its rules before you rely on it.\n"
    );
    assert_eq!(opted, format!("{changed}{notice}"));
    let actions = format!("  actions      review: practice; approve: ask ({WIDGETS}: auto)\n");
    assert!(opted.contains(&actions), "{opted}");
    let by_url = "approve@https://GitHub.com/Contoso-Labs/Widgets=auto";
    let again = ok(
        home,
        "alice",
        &["action", "set", "Review", "--action", by_url],
    );
    assert_eq!(again, changed);
    assert_eq!(kept(), [review.clone(), release.clone()]);
    let json = ok(home, "alice", &["action", "list", "--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        json["handlers"][0]["actions"],
        json!({
            "review": { "policy": "practice" },
            "approve": { "policy": "ask", "repos": { WIDGETS: "auto" } },
        })
    );
    assert_eq!(json["handlers"][0]["about_shown"], REVIEW_ABOUT);
    assert_eq!(json["handlers"][1]["on"], false);
    assert_eq!(json["policies"], json!(["off", "practice", "ask", "auto"]));
    assert_eq!(json["auto_approvals_forbidden_by"], Value::Null);
    let forbidden = [("PROOFKIN_APPROVE_AUTO", "forbidden")];
    let (success, shown, err) = inbox_with(home, "alice", &["action", "list"], &forbidden);
    assert!(success, "{err}");
    let asks = "automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: where a handler \
                approves pull requests on its own, it asks you instead\n";
    assert!(shown.ends_with(asks), "{shown}");

    // A new condition keeps the follow's bounds, and a bound given keeps its condition.
    ok(
        home,
        "alice",
        &["action", "set", "release", "--every-mins", "30"],
    );
    let until = [
        "action",
        "set",
        "release",
        "--until",
        "mail-answered",
        "--on",
    ];
    ok(home, "alice", &until);
    release.on = true;
    release.follow = Some(Follow {
        every_mins: 30,
        for_hours: 48,
        ..Follow::new(Until::MailAnswered)
    });
    assert_eq!(kept(), [review.clone(), release.clone()]);

    let own = format!("approve@{WIDGETS}");
    let cleared = ok(
        home,
        "alice",
        &[
            "action",
            "set",
            "review",
            "--off",
            "--action",
            "plan=ask",
            "--no-action",
            "review",
            "--no-action",
            &own,
            "--instructions",
            "",
            "--no-skills",
            "--no-mcp",
            "--no-follow",
            "--auto",
            "away",
            "--workiq-calls-per-day",
            "5",
        ],
    );
    let review = Handler {
        on: false,
        actions: BTreeMap::from([
            (ActionKind::Approve, ActionPolicy::of(Policy::Ask)),
            (ActionKind::Plan, ActionPolicy::of(Policy::Ask)),
        ]),
        budget: Budget {
            model_calls_per_day: 20,
            workiq_calls_per_day: 5,
            ..Budget::default()
        },
        ..Handler::new("review", REVIEW_ABOUT)
    };
    assert_eq!(kept(), [review.clone(), release.clone()]);
    let head = "profile 'alice': changed the handler 'review'";
    assert_eq!(cleared, listed(head, &[&review]));

    let removed = ok(home, "alice", &["action", "remove", "REVIEW"]);
    assert_eq!(
        removed,
        "profile 'alice': removed the handler 'review': its follows stop, and its runs stay in \
         the Inbox until they expire\n"
    );
    assert_eq!(kept(), [release.clone()]);
    let one = ok(home, "alice", &["action", "list"]);
    assert_eq!(one, listed("profile 'alice': 1 Inbox handler", &[&release]));

    // A handler added approving on its own in widgets says so too.
    let approving = "Someone asks Alice to approve a pull request";
    let approvals = [
        "action",
        "add",
        "approvals",
        "--about",
        approving,
        "--action",
        &opt_in,
    ];
    let added = ok(home, "alice", &approvals);
    let notice = format!(
        "The handler approvals now approves pull requests on its own, in your name, in \
         {WIDGETS} (only while you are away). Your organization may require a human reviewer, \
         and an automatic approval isn't one: check its rules before you rely on it.\n"
    );
    assert!(added.ends_with(&notice), "{added}");
}

/// `proofkin inbox action` refuses, saying why and changing nothing: a kind triage keeps for
/// itself or one with a handler already; a custom kind without what it covers; no action, an
/// action or a policy it doesn't know, or a repository's own policy without its policy;
/// approving on its own anywhere but in repositories opted in one by one, or in a repository
/// not connected; a skill or an MCP tool the profile can't give (Work IQ, or a tool its server
/// doesn't let tasks call); a follow's bounds out of range or without a condition, two
/// conditions or an empty one; and a budget out of range. `set` and `remove` refuse a kind with
/// no handler, and `set` a change of nothing, taking away an action or a repository's own
/// policy the handler doesn't have, and approving on its own for every repository. While
/// automatic approvals are forbidden, by `PROOFKIN_APPROVE_AUTO` or the profile's setting, no
/// repository can be opted in. A digital worker has no Inbox: each command refuses it.
#[test]
fn the_inbox_action_commands_refuse_what_a_handler_cant_have_and_change_nothing() {
    let root = tempfile::tempdir().unwrap();
    let profiles = root.path().join("profiles");
    let profile = Profile::open_in(&profiles, "alice").unwrap();
    seed(&profile);
    give_tools(&profile, root.path());
    let home = root.path();
    let review = [
        "action",
        "add",
        "review",
        "--about",
        REVIEW_ABOUT,
        "--action",
        "review",
        "--action",
        "approve",
    ];
    ok(home, "alice", &review);
    let path = Handlers::path(&profile);
    let kept = std::fs::read(&path).unwrap();
    let refused = |args: &[&str], env: &[(&str, &str)], said: &str| {
        let (success, _, err) = inbox_with(home, "alice", args, env);
        assert!(!success, "{args:?} isn't refused");
        assert!(err.contains(said), "{args:?}: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), kept, "{args:?}");
    };

    let own = format!("approve@{WIDGETS}");
    let opt_in = format!("approve@{WIDGETS}=auto");
    let gadgets = "approve@github.com/contoso-labs/gadgets=auto";
    let mailed = ["--action", "reply", "--until", "mail-answered"];
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec![
                "action", "add", "fyi", "--about", "Notes", "--action", "reply",
            ],
            "a kind can't be called 'fyi': the Inbox counts triages that named no kind",
        ),
        (
            vec![
                "action", "add", "Review", "--about", "Again", "--action", "reply",
            ],
            "the kind 'review' has a handler already: change it, or remove it first",
        ),
        (
            vec!["action", "add", "deploy", "--action", "reply"],
            "--about: say what the kind 'deploy' covers, in a line: triage reads it",
        ),
        (
            deploy(&[]),
            "--action: give the handler the actions it may take",
        ),
        (
            deploy(&["--action", "merge=auto"]),
            "\"merge\" isn't an action (they are reply, reply-mail, comment, review, approve, \
             plan, file)",
        ),
        (
            deploy(&["--action", "reply=sometimes"]),
            "\"sometimes\" isn't a policy (they are off, practice, ask, auto)",
        ),
        (
            deploy(&["--action", &own]),
            "give the repository's own policy, as approve@REPO=POLICY",
        ),
        (
            deploy(&["--action", "approve=auto"]),
            "approving on its own is only for the repositories you opt in, one by one, as \
             approve@REPO=auto",
        ),
        (
            deploy(&["--action", gadgets]),
            "--action: an action's policy names a repository: \
             \"github.com/contoso-labs/gadgets\" isn't a connected repository",
        ),
        (
            deploy(&["--action", "reply", "--skills", "release-notez"]),
            "--skills: there is no skill 'release-notez'",
        ),
        (
            deploy(&["--action", "reply", "--mcp", "workiq=search"]),
            "--mcp: a handler can't use the MCP server 'workiq': it is Work IQ",
        ),
        (
            deploy(&["--action", "reply", "--mcp", "tickets=close_ticket"]),
            "--mcp: the MCP server 'tickets' doesn't let tasks call 'close_ticket'",
        ),
        (
            deploy(&[&mailed[..], &["--every-mins", "4"]].concat()),
            "a follow looks every 5 to 1440 minutes, not 4",
        ),
        (
            deploy(&[&mailed[..], &["--for-hours", "337"]].concat()),
            "a follow lasts 1 hour to 14 days, not 337 hours",
        ),
        (
            deploy(&[&mailed[..], &["--max-runs", "101"]].concat()),
            "a follow runs 1 to 100 times, not 101",
        ),
        (
            deploy(&["--action", "reply", "--every-mins", "10"]),
            "--every-mins, --for-hours and --max-runs bound a follow: say until when it follows",
        ),
        (
            deploy(&[&mailed[..], &["--until-condition", "it ships"]].concat()),
            "cannot be used with",
        ),
        (
            deploy(&["--action", "reply", "--until-condition", " "]),
            "say when the follow is done, in a line",
        ),
        (
            deploy(&["--action", "reply", "--model-calls-per-day", "0"]),
            "a handler makes 1 to 1000 model calls a day, not 0",
        ),
        (
            vec!["action", "set", "deploy", "--on"],
            "there is no handler of the kind \"deploy\" (proofkin inbox action list --profile \
             alice lists them)",
        ),
        (vec!["action", "set", "review"], "give a setting to change"),
        (
            vec!["action", "set", "review", "--no-action", "plan"],
            "the handler 'review' doesn't take the action plan",
        ),
        (
            vec!["action", "set", "review", "--no-action", &own],
            "the handler 'review' has no policy of its own for approve in \
             github.com/contoso-labs/widgets",
        ),
        (
            vec!["action", "set", "review", "--action", "approve=auto"],
            "approving on its own is only for the repositories you opt in",
        ),
        (
            vec!["action", "remove", "deploy"],
            "there is no handler of the kind \"deploy\"",
        ),
    ];
    for (args, said) in &cases {
        refused(args, &[], said);
    }

    let set = ["action", "set", "review", "--action", &opt_in];
    let by_env = [("PROOFKIN_APPROVE_AUTO", "forbidden")];
    let forbidden = "--action: automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: \
                     approving asks or is off";
    refused(&set, &by_env, forbidden);
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let forbidden = "--action: automatic approvals are forbidden by this profile's setting: \
                     approving asks or is off";
    refused(&set, &[], forbidden);
    refused(&deploy(&["--action", &opt_in]), &[], forbidden);

    let mut helper = Profile::open_in(&profiles, "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    for args in [
        &["action", "list"][..],
        &review,
        &["action", "set", "review", "--on"],
        &["action", "remove", "review"],
    ] {
        let (allowed, _, err) = inbox(home, "helper", args);
        assert!(!allowed, "{args:?}");
        assert!(err.contains("is a digital worker of 'alice'"), "{err}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), kept);
}

/// `proofkin inbox action follows list` lists the handlers' follows, newest first: what each
/// follows and until when, where it stands with its runs and looks and why it waits, and while
/// it follows, when it looks next and its deadline, in local time; `--json` answers as the API
/// does. `extend` gives a follow more hours and runs, refusing an extension of nothing, or past
/// 14 days from when it started or 100 runs, naming the option and changing nothing. `stop`
/// ends it. Both refuse a follow that ended or isn't there.
#[test]
fn the_inbox_action_follows_commands_list_stop_and_extend_follows() {
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&root.path().join("profiles"), "alice").unwrap();
    let seeded = seed(&profile);
    let home = root.path();
    let none = ok(home, "alice", &["action", "follows", "list"]);
    assert!(none.starts_with("profile 'alice' has no follows"), "{none}");

    let now = proofkin::runs::unix_now();
    let local = |at: u64| {
        let at = chrono::DateTime::from_timestamp(i64::try_from(at).unwrap(), 0).unwrap();
        let at = at.with_timezone(&chrono::Local);
        at.format("%Y-%m-%d %H:%M").to_string()
    };
    let why = "it waits for its handler's budget until midnight: its handler's daily budget of \
               300 looks is spent";
    let followed: Followed = serde_json::from_value(json!({
        "id": "0a1b2c3d", "handler": "pr-review", "request": seeded.waiting,
        "thing": { "kind": "pull-request", "repo": WIDGETS, "number": 12 },
        "until": "pull-request-approved", "every_mins": 10, "max_runs": 5,
        "started": now, "deadline": now + 72 * HOUR, "status": "following",
        "runs": 1, "looks": 4, "why": why, "looked": now, "next": now + 600,
        "paused": now + 3 * HOUR, "woken": "it waited for its budget",
        "seen": { "at": now, "facts": { "state": "open" } },
    }))
    .unwrap();
    Follows::update(&profile, |follows| {
        follows.follows.push(followed);
        Ok(())
    })
    .unwrap();
    let listed = ok(home, "alice", &["action", "follows", "list"]);
    let lines = [
        "profile 'alice': 1 follow".to_owned(),
        format!(
            "0a1b2c3d  pr-review follows pull request {WIDGETS}#12 until its pull request is \
             approved"
        ),
        format!("  state      following: 1 of 5 runs, 4 looks; {why}"),
        format!("  next look  {}", local(now + 3 * HOUR)),
        format!("  deadline   {}", local(now + 72 * HOUR)),
    ];
    assert_eq!(listed, format!("{}\n", lines.join("\n")));
    let json: Value =
        serde_json::from_str(&ok(home, "alice", &["action", "follows", "list", "--json"])).unwrap();
    let follow = &json["follows"][0];
    assert_eq!(follow["id"], "0a1b2c3d", "{json}");
    assert_eq!(follow["what"], format!("pull request {WIDGETS}#12"));
    assert_eq!(follow["deadline_ms"], (now + 72 * HOUR) * 1000);

    let kept = std::fs::read(Follows::path(&profile)).unwrap();
    for (more, said) in [
        (&[][..], "--hours: give the hours or the runs to add"),
        (
            &["--hours", "300"][..],
            "--hours: a follow lasts at most 14 days from when it started: it can have 264 more \
             hours at most",
        ),
        (
            &["--runs", "96"][..],
            "--runs: a follow runs at most 100 times: it can have 95 more runs at most",
        ),
    ] {
        let mut args = vec!["action", "follows", "extend", "0a1b2c3d"];
        args.extend_from_slice(more);
        let (success, _, err) = inbox(home, "alice", &args);
        assert!(!success, "{args:?}");
        assert!(err.contains(said), "{err}");
    }
    assert_eq!(std::fs::read(Follows::path(&profile)).unwrap(), kept);
    let more = [
        "action", "follows", "extend", "0a1b2c3d", "--hours", "24", "--runs", "2",
    ];
    let extended = ok(home, "alice", &more);
    assert!(
        extended.starts_with("profile 'alice': extended the follow 0a1b2c3d\n"),
        "{extended}"
    );
    let deadline = format!("  deadline   {}\n", local(now + 96 * HOUR));
    assert!(extended.contains(&deadline), "{extended}");
    let kept = Follows::load(&profile).unwrap().follows[0].clone();
    assert_eq!((kept.deadline, kept.max_runs), (now + 96 * HOUR, 7));

    let stopped = ok(home, "alice", &["action", "follows", "stop", "0a1b2c3d"]);
    let said = "profile 'alice': stopped the follow 0a1b2c3d: it looks no more, and its handler \
                goes on running on its request's triages\n";
    assert!(stopped.starts_with(said), "{stopped}");
    let state = "  state      stopped: 1 of 7 runs, 4 looks; stopped by you\n";
    assert!(stopped.contains(state), "{stopped}");
    let kept = Follows::load(&profile).unwrap().follows[0].clone();
    assert_eq!(kept.status, FollowStatus::Stopped);
    let ended = "it doesn't follow any more: it is stopped (stopped by you) (proofkin inbox action \
                 follows list lists them)";
    let missing = "there is no follow \"ffffffff\" (proofkin inbox action follows list lists them)";
    for (args, said) in [
        (&["action", "follows", "stop", "0a1b2c3d"][..], ended),
        (
            &["action", "follows", "extend", "0a1b2c3d", "--hours", "1"][..],
            ended,
        ),
        (&["action", "follows", "stop", "ffffffff"][..], missing),
    ] {
        let (success, _, err) = inbox(home, "alice", args);
        assert!(!success, "{args:?}");
        assert!(err.contains(said), "{err}");
    }
}

/// #2189's settings from the CLI: `proofkin inbox action add pr-review --builtin pr-review`
/// makes the handler in practice, replying and reviewing on its own and approving at ask once
/// it is live, following its pull request every 10 minutes for 72 hours and 5 runs; `--places`
/// names where it takes requests and `--setting` its built-in's own settings, which `list`
/// shows in words. `set` takes it live, changes only the settings it names, puts one back at
/// its default with `NAME=`, and takes requests everywhere again with `--places everywhere`. A
/// setting out of bounds or of the wrong shape, a place Proofkin doesn't know and a mode that
/// isn't one are refused, naming the option, and change nothing.
#[test]
fn the_inbox_action_commands_set_a_handlers_mode_places_and_built_in_settings() {
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&root.path().join("profiles"), "alice").unwrap();
    seed(&profile);
    let home = root.path();
    let kept = || Handlers::load(&profile).unwrap().handlers;
    let settings = |value: Value| value.as_object().cloned().unwrap();

    let added = ok(
        home,
        "alice",
        &[
            "action",
            "add",
            "pr-review",
            "--builtin",
            "pr-review",
            "--places",
            "mail,one-on-one",
            "--setting",
            "max_lines=800",
            "--setting",
            "tone=friendly",
        ],
    );
    let handler = kept()[0].clone();
    assert_eq!(handler.mode, Mode::Practice);
    assert_eq!(handler.places, [Where::OneOnOne, Where::Mail]);
    let given = settings(json!({ "max_lines": 800, "tone": "friendly" }));
    assert_eq!(handler.settings, given);
    let head = "profile 'alice': added the handler 'pr-review'";
    assert_eq!(added, listed(head, &[&handler]));
    for row in [
        "  mode         practice: it drafts every change for you to grade, whatever its policy\n",
        "  places       your 1:1 chats in Teams and your mail\n",
        "  actions      reply: auto; review: auto; approve: ask\n",
        "  follow       until its pull request is approved, looking every 10 minutes, for 72 \
         hours and 5 runs at most\n",
        "  size limit   800 lines and 60 files\n",
        "  reviews      3 times a day at most\n",
        "  tone         friendly\n",
    ] {
        assert!(added.contains(row), "{row}: {added}");
    }

    let set = ok(
        home,
        "alice",
        &[
            "action",
            "set",
            "pr-review",
            "--mode",
            "live",
            "--places",
            "everywhere",
            "--setting",
            "max_lines=",
            "--setting",
            "max_reviews_per_day=2",
        ],
    );
    let handler = kept()[0].clone();
    assert_eq!((handler.mode, handler.places.clone()), (Mode::Live, vec![]));
    let given = settings(json!({ "tone": "friendly", "max_reviews_per_day": 2 }));
    assert_eq!(handler.settings, given);
    for row in [
        "  mode         live: each change goes by its policy\n",
        "  places       everywhere the Inbox reads\n",
        "  size limit   1,500 lines and 60 files\n",
        "  reviews      2 times a day at most\n",
    ] {
        assert!(set.contains(row), "{row}: {set}");
    }

    let before = std::fs::read(Handlers::path(&profile)).unwrap();
    for (args, said) in [
        (
            &["--setting", "max_lines=0"][..],
            "--setting: the handler reviews pull requests of 1 to 20,000 lines at most, not 0",
        ),
        (
            &["--setting", "tone=loud"][..],
            "--setting: max_lines and max_files are whole numbers",
        ),
        (&["--places", "chats"][..], "\"chats\" isn't a place"),
        (&["--mode", "sometimes"][..], "invalid value 'sometimes'"),
    ] {
        let mut all = vec!["action", "set", "pr-review"];
        all.extend_from_slice(args);
        let (success, _, err) = inbox(home, "alice", &all);
        assert!(!success, "{args:?}");
        assert!(err.contains(said), "{args:?}: {err}");
    }
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), before);
}

/// `proofkin inbox assigned-work show` shows the built-in assigned-work handler's settings
/// (#2193), saying what none of them means and, until the owner makes a handler from it, how to;
/// then each plan it follows through, with that plan's pull request, its deadline and its next
/// look. `set` changes only what it is given: a host in lower case with each of the owner's names
/// once, and a repository named by its URL as the Inbox names it, with its members once and
/// without their @; `--no-members` takes a repository's members away. A repository that isn't
/// connected, a member that isn't one, a value without its key, taking away what isn't there,
/// and nothing to change are refused, naming the option, and change nothing. `proofkin inbox
/// follow list` lists every follow; `extend` gives one more hours and runs, and `stop` stops it,
/// after which it can't be extended. A digital worker has none of it.
#[test]
fn the_assigned_work_commands_show_and_change_its_settings_and_its_follows() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let profile = Profile::open_in(&profiles, "alice").unwrap();
    let seeded = seed(&profile);
    let home = home.path();
    let path = assigned_work::Settings::path(&profile);

    let shown = ok(home, "alice", &["assigned-work", "show"]);
    assert_eq!(
        shown,
        "profile 'alice': the assigned-work handler's settings\n  work repositories only  no: \
         in every repository on for your Inbox\n  your names              none: work assigned to \
         the accounts your repositories are connected with\n  members                 none: \
         no plan is drafted for any repository's work\nno handler is made from it yet: add one \
         with: proofkin inbox action add work-item --builtin assigned-work --profile alice\nit \
         follows 0 issues or work items through now\n"
    );
    assert!(!path.exists(), "showing them writes nothing");

    let set = ok(
        home,
        "alice",
        &[
            "assigned-work",
            "set",
            "--work-repositories-only",
            "on",
            "--me",
            "GitHub.com=alice-gh, Alice-GH",
            "--members",
            "https://github.com/contoso-labs/widgets=@devbox1,#work,devbox1",
        ],
    );
    assert_eq!(
        set,
        format!(
            "profile 'alice': changed the assigned-work handler's settings\n  work repositories \
             only  yes\n  your names              github.com: alice-gh\n  members                 \
             {WIDGETS}: devbox1, #work\n"
        )
    );
    let saved = assigned_work::Settings::load(&profile).unwrap();
    assert_eq!(saved.members_of(WIDGETS), ["devbox1", "#work"]);
    assert_eq!(saved.names_on("github.com"), ["alice-gh"]);

    let kept = std::fs::read(&path).unwrap();
    let refusals: [(&[&str], &str); 6] = [
        (
            &["--members", "github.com/contoso-labs/site=devbox1"],
            "--members: \"members\" names a repository: ",
        ),
        (
            &["--members", "github.com/contoso-labs/widgets=dev box"],
            "--members: \"dev box\" isn't a member",
        ),
        (
            &["--members", "github.com/contoso-labs/widgets"],
            "--members takes REPO=MEMBER,MEMBER",
        ),
        (
            &["--me", "github.com=alice smith"],
            "--me: \"alice smith\" isn't a login on github.com",
        ),
        (
            &["--no-me", "dev.azure.com"],
            "--me: you have no names on \"dev.azure.com\" to take away",
        ),
        (&[], "give a setting to change"),
    ];
    for (args, said) in refusals {
        let (success, _, err) = inbox(home, "alice", &[&["assigned-work", "set"], args].concat());
        assert!(!success, "{args:?} isn't refused");
        assert!(err.contains(said), "{args:?}: {err}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), kept);

    // A handler made from it, and a plan it follows through, besides another handler's follow.
    ok(
        home,
        "alice",
        &["action", "add", "work-item", "--builtin", "assigned-work"],
    );
    let now = proofkin::runs::unix_now();
    let follow = |id: &str, handler: &str, thing: Value, through: Value| -> Followed {
        serde_json::from_value(json!({
            "id": id, "handler": handler, "request": seeded.waiting, "thing": thing,
            "until": "pull-request-merged", "every_mins": 30, "max_runs": 10,
            "started": now, "deadline": now + 168 * HOUR, "status": "following",
            "through": through,
        }))
        .unwrap()
    };
    let issue = json!({ "kind": "issue", "repo": WIDGETS, "number": 5 });
    let plan = json!({ "repo": WIDGETS, "plan": 7, "run": "run-7", "pull": 12 });
    let pull = json!({ "kind": "pull-request", "repo": WIDGETS, "number": 9 });
    Follows::update(&profile, |follows| {
        follows
            .follows
            .push(follow("0a1b2c3d", "work-item", issue, plan));
        follows
            .follows
            .push(follow("1b2c3d4e", "review", pull, Value::Null));
        Ok(())
    })
    .unwrap();
    let shown = ok(home, "alice", &["assigned-work", "show"]);
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(lines.len(), 6, "{shown}");
    assert!(!shown.contains("no handler is made from it yet"), "{shown}");
    assert_eq!(lines[4], "it follows 1 issue or work item through now");
    let through = format!(
        "0a1b2c3d work-item: issue {WIDGETS}#5 and its pull request {WIDGETS}#12 until its pull \
         request is merged: following, 0 of 10 runs; stops by "
    );
    assert!(lines[5].starts_with(&through), "{shown}");
    let json = ok(home, "alice", &["assigned-work", "show", "--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        json["settings"]["members"][WIDGETS],
        json!(["devbox1", "#work"])
    );
    assert_eq!(json["error"], Value::Null);
    assert_eq!(json["handler"], true, "{json}");
    let listed: Vec<&Value> = json["follows"].as_array().unwrap().iter().collect();
    assert_eq!(listed.len(), 1, "{json}");
    assert_eq!(listed[0]["through"]["pull"], 12);
    assert_eq!(listed[0]["deadline_ms"], (now + 168 * HOUR) * 1000);

    let follows = ok(home, "alice", &["follow", "list"]);
    let lines: Vec<&str> = follows.lines().collect();
    assert_eq!(
        lines[0], "profile 'alice': 2 follows, 2 following",
        "{follows}"
    );
    assert!(
        lines[1].starts_with("1b2c3d4e review: pull request "),
        "{follows}"
    );
    assert!(lines[2].starts_with(&through), "{follows}");
    let extended = ok(
        home,
        "alice",
        &[
            "follow", "extend", "0a1b2c3d", "--hours", "24", "--runs", "2",
        ],
    );
    assert!(
        extended.starts_with("profile 'alice': extended the follow 0a1b2c3d\n"),
        "{extended}"
    );
    let kept = Follows::load(&profile).unwrap();
    let longer = kept.follows.iter().find(|f| f.id == "0a1b2c3d").unwrap();
    assert_eq!((longer.deadline, longer.max_runs), (now + 192 * HOUR, 12));
    let (refused, _, err) = inbox(home, "alice", &["follow", "extend", "0a1b2c3d"]);
    assert!(!refused && err.contains("--hours: "), "{err}");
    let stopped = ok(home, "alice", &["follow", "stop", "0a1b2c3d"]);
    assert!(
        stopped.starts_with("profile 'alice': stopped the follow 0a1b2c3d\n"),
        "{stopped}"
    );
    assert!(
        stopped.contains(": stopped, 0 of 12 runs; ended "),
        "{stopped}"
    );
    let (refused, _, err) = inbox(
        home,
        "alice",
        &["follow", "extend", "0a1b2c3d", "--hours", "1"],
    );
    assert!(!refused && err.contains("doesn't follow any more"), "{err}");

    let taken = ok(
        home,
        "alice",
        &[
            "assigned-work",
            "set",
            "--no-members",
            "GITHUB.COM/contoso-labs/widgets",
        ],
    );
    assert!(
        taken.ends_with(
            "members                 none: no plan is drafted for any repository's work\n"
        ),
        "{taken}"
    );
    assert!(
        assigned_work::Settings::load(&profile)
            .unwrap()
            .members
            .is_empty()
    );

    let mut helper = Profile::open_in(&profiles, "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    for args in [
        &["assigned-work", "show"][..],
        &["assigned-work", "set", "--work-repositories-only", "off"],
        &["follow", "list"],
    ] {
        let (allowed, _, err) = inbox(home, "helper", args);
        assert!(!allowed, "{args:?}");
        assert!(err.contains("is a digital worker of 'alice'"), "{err}");
    }
}

struct Response {
    status: u16,
    body: Value,
}

/// The web UI of `profile`'s agent: its port and its access token.
async fn web_ui(home: &Path, profile: &Profile) -> (Agent, u16, String) {
    let mut config = AgentConfig::new(&profile.name, SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (agent, port.parse().unwrap(), token.to_owned())
}

/// `method path` with `body` on the web UI at `port`, as `token` if any.
async fn call(port: u16, token: Option<&str>, method: &str, path: &str, body: Value) -> Response {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head += &format!("Authorization: Bearer {token}\r\n");
    }
    if !body.is_empty() {
        head += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    Response {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        body: serde_json::from_str(body).unwrap_or(Value::Null),
    }
}

/// The Inbox's API answers only the owner's own session: without a token, or with the token
/// of agents connected over MCP or A2A, each route is refused and tells nothing of a request;
/// on a digital worker's agent each is forbidden. The owner gets her requests, those waiting
/// first, each with where it was asked and its https link (a script link is none), its triage
/// and why, and how many are in each state; one request in full; she grades a triage, which
/// counts in how often triage was right per kind, and can't grade one not triaged yet; a wrong
/// kind's grade names the right kind, one the list offers, and a right kind's or an unknown one
/// is refused (#2564); the list says why requests wait for triage when its last look failed;
/// she ignores a request, stops ignoring it, which is refused for one not ignored (#2669), and
/// has it triaged again; she changes a connected repository's Inbox
/// settings, refused for one not connected; and she turns the daily digest off.
#[tokio::test]
async fn the_inbox_api_answers_only_the_owners_session_and_changes_only_the_inbox() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());

    let connected = call(port, owner, "POST", "/api/connect", Value::Null).await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    let integration = connected.body["token"].as_str().unwrap().to_owned();
    let one = format!("/api/inbox/requests/{}", seeded.waiting);
    let routes = [
        ("GET", "/api/inbox".to_owned(), Value::Null),
        ("GET", "/api/inbox/counts".to_owned(), Value::Null),
        ("GET", one.clone(), Value::Null),
        ("POST", format!("{one}/ignore"), Value::Null),
        ("POST", format!("{one}/unignore"), Value::Null),
        ("POST", format!("{one}/retriage"), Value::Null),
        (
            "POST",
            "/api/inbox/bulk".to_owned(),
            json!({ "action": "ignore", "ids": [&seeded.waiting] }),
        ),
        (
            "POST",
            format!("{one}/grade"),
            json!({ "kind_right": true, "repo_right": true }),
        ),
        ("GET", "/api/inbox/repos".to_owned(), Value::Null),
        (
            "PUT",
            "/api/inbox/repos".to_owned(),
            json!({ "repo": WIDGETS, "on": false }),
        ),
        ("GET", "/api/inbox/digest".to_owned(), Value::Null),
        (
            "PUT",
            "/api/inbox/digest".to_owned(),
            json!({ "daily": false }),
        ),
    ];
    for token in [None, Some(integration.as_str())] {
        for (method, path, body) in &routes {
            let denied = call(port, token, method, path, body.clone()).await;
            assert_eq!(denied.status, 401, "{method} {path}: {}", denied.body);
            assert!(!denied.body.to_string().contains("review"), "{path}");
        }
    }
    let unchanged = Requests::load(&profile).unwrap();
    assert_eq!(
        unchanged.get(&seeded.waiting).unwrap().state,
        State::Waiting
    );
    assert!(unchanged.get(&seeded.waiting).unwrap().grades.is_empty());

    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let ids: Vec<&str> = listed.body["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [&seeded.waiting, &seeded.new, &seeded.fyi]);
    assert_eq!(listed.body["on"], true);
    assert_eq!(
        listed.body["counts"],
        json!({ "waiting": 1, "new": 1, "triaged": 1, "ignored": 0 })
    );
    let waiting = &listed.body["requests"][0];
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["link"], WIDGETS_PR);
    assert_eq!(waiting["places"][0]["source"], "teams");
    assert_eq!(waiting["places"][0]["where"], "a group chat");
    assert_eq!(waiting["triage"]["verdict"], "act");
    assert_eq!(waiting["triage"]["repo"], WIDGETS);
    assert_eq!(waiting["triage"]["why"], "Ada asks Alice by name");
    assert_eq!(waiting["triage"]["by"], "model");
    assert_eq!(waiting["triage"]["current"], true);
    assert!(waiting.get("items").is_none(), "{waiting}");
    assert_eq!(listed.body["requests"][1]["link"], Value::Null);
    assert_eq!(listed.body["requests"][1]["triage"], Value::Null);
    // Triage hasn't failed: nothing says why a request isn't triaged. The kinds a grade can
    // name as right end with the verdicts no kind fits.
    assert_eq!(listed.body["untriaged"], Value::Null);
    assert_eq!(listed.body["triage_error"], Value::Null);
    let kinds = listed.body["kinds"].as_array().unwrap();
    assert_eq!(
        kinds[kinds.len() - 3..],
        [json!("act"), json!("fyi"), json!("none")]
    );
    // Its last look failed, the model being signed out: the list says so, and why.
    let signed_out = "Copilot isn't signed in: run proofkin login";
    TriageStatus::record(&profile, 1_700_000_000, Some(signed_out)).unwrap();
    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    let untriaged = listed.body["untriaged"].as_str().unwrap();
    assert!(untriaged.starts_with("Triage can't run: "), "{untriaged}");
    assert!(untriaged.ends_with("signed in."), "{untriaged}");
    assert_eq!(
        listed.body["triage_error"],
        json!({ "error": signed_out, "at_ms": 1_700_000_000_000u64 })
    );
    TriageStatus::record(&profile, 1_700_000_060, None).unwrap();
    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.body["triage_error"], Value::Null);

    let full = call(
        port,
        owner,
        "GET",
        &format!("/api/inbox/requests/{}", seeded.new),
        Value::Null,
    )
    .await;
    assert_eq!(full.status, 200, "{}", full.body);
    assert_eq!(full.body["items"][0]["subject"], CLEARING);
    assert_eq!(full.body["items"][0]["link"], Value::Null);
    let missing = call(
        port,
        owner,
        "GET",
        "/api/inbox/requests/nope0000",
        Value::Null,
    )
    .await;
    assert_eq!(missing.status, 404, "{}", missing.body);

    let grade = json!({ "kind_right": false, "repo_right": true });
    let graded = call(port, owner, "POST", &format!("{one}/grade"), grade).await;
    assert_eq!(graded.status, 200, "{}", graded.body);
    assert_eq!(graded.body["request"]["graded"]["kind_right"], false);
    assert_eq!(graded.body["request"]["graded"]["repo_right"], true);
    assert_eq!(
        graded.body["tallies"],
        json!({ "act": { "graded": 1, "kind_right": 0, "repo_right": 1, "right": 0 } })
    );
    let bad = json!({ "kind_right": "yes", "repo_right": true });
    let refused = call(port, owner, "POST", &format!("{one}/grade"), bad).await;
    assert_eq!(
        (refused.status, &refused.body["field"]),
        (400, &json!("kind_right"))
    );
    // A wrong kind can name the right one, from those the agent lists; a right kind can't.
    let right = json!({ "kind_right": false, "repo_right": true, "right_kind": "FYI" });
    let regraded = call(port, owner, "POST", &format!("{one}/grade"), right).await;
    assert_eq!(regraded.status, 200, "{}", regraded.body);
    assert_eq!(regraded.body["request"]["graded"]["right_kind"], "fyi");
    for body in [
        json!({ "kind_right": false, "repo_right": true, "right_kind": "no-such-kind" }),
        json!({ "kind_right": true, "repo_right": true, "right_kind": "fyi" }),
        json!({ "kind_right": false, "repo_right": true, "right_kind": 3 }),
    ] {
        let refused = call(port, owner, "POST", &format!("{one}/grade"), body).await;
        assert_eq!(
            (refused.status, &refused.body["field"]),
            (400, &json!("right_kind")),
            "{}",
            refused.body
        );
    }
    let kept = Requests::load(&profile).unwrap();
    let grades = &kept.get(&seeded.waiting).unwrap().grades;
    let right_kinds: Vec<_> = grades.iter().map(|g| g.right_kind.as_deref()).collect();
    assert_eq!(
        right_kinds,
        [Some("fyi")],
        "a refused grade changes nothing"
    );
    let untriaged = format!("/api/inbox/requests/{}/grade", seeded.new);
    let both = json!({ "kind_right": true, "repo_right": true });
    let refused = call(port, owner, "POST", &untriaged, both).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("no triage")
    );

    let ignored = call(port, owner, "POST", &format!("{one}/ignore"), Value::Null).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);
    assert_eq!(ignored.body["request"]["state"], "ignored");
    // Stop ignoring puts it back where its triage put it, with nothing saying it came back;
    // a request that isn't ignored is refused (#2669).
    let unignore = format!("{one}/unignore");
    let back = call(port, owner, "POST", &unignore, Value::Null).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(back.body["request"]["state"], "waiting");
    assert_eq!(back.body["request"]["back"], Value::Null);
    assert!(back.body["tallies"].is_object(), "{}", back.body);
    let refused = call(port, owner, "POST", &unignore, Value::Null).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.body["error"].as_str().unwrap();
    assert!(error.contains("isn't ignored"), "{error}");
    let missing = call(
        port,
        owner,
        "POST",
        "/api/inbox/requests/0000aaaa/unignore",
        Value::Null,
    );
    assert_eq!(missing.await.status, 404);
    let again = call(port, owner, "POST", &format!("{one}/retriage"), Value::Null).await;
    assert_eq!(again.body["request"]["state"], "new");
    assert_eq!(again.body["request"]["triage"], Value::Null);

    let change = json!({ "repo": WIDGETS, "keywords": ["widget"], "work": true });
    let set = call(port, owner, "PUT", "/api/inbox/repos", change).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.body["repos"][0]["name"], WIDGETS);
    assert_eq!(set.body["repos"][0]["keywords"], json!(["widget"]));
    assert_eq!(set.body["repos"][0]["work"], true);
    assert_eq!(
        set.body["repos"][0]["uses"],
        json!({ "kind": "github", "repo": "contoso-labs/widgets" })
    );
    for (body, field) in [
        (
            json!({ "repo": "github.com/contoso-labs/gadgets", "on": true }),
            "repo",
        ),
        (
            json!({ "repo": WIDGETS, "description": "two\nlines" }),
            "description",
        ),
        (json!({ "repo": WIDGETS, "colour": "blue" }), "repo.colour"),
    ] {
        let refused = call(port, owner, "PUT", "/api/inbox/repos", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }

    let digest = call(port, owner, "GET", "/api/inbox/digest", Value::Null).await;
    assert_eq!(digest.status, 200, "{}", digest.body);
    assert_eq!(digest.body["daily"], true);
    let off = call(
        port,
        owner,
        "PUT",
        "/api/inbox/digest",
        json!({ "daily": false }),
    )
    .await;
    assert_eq!(off.body["daily"], false, "{}", off.body);
    agent.shutdown().await;

    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    let (worker, port, token) = web_ui(home.path(), &helper).await;
    for (method, path, body) in &routes {
        let refused = call(port, Some(&token), method, path, body.clone()).await;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
        let error = refused.body["error"].as_str().unwrap();
        assert!(error.contains("is a digital worker of 'alice'"), "{error}");
    }
    worker.shutdown().await;
}

/// `POST /api/inbox/bulk` (#2893) on the web UI at `port`, as the owner, `token`: `action` on
/// `ids`.
async fn bulk(port: u16, token: &str, action: &str, ids: &[&str]) -> Response {
    let body = json!({ "action": action, "ids": ids });
    call(port, Some(token), "POST", "/api/inbox/bulk", body).await
}

/// The states of `ids` in `profile`'s Inbox, as kept.
fn states(profile: &Profile, ids: &[&str]) -> Vec<State> {
    let requests = Requests::load(profile).unwrap();
    ids.iter()
        .map(|id| requests.get(id).unwrap().state)
        .collect()
}

/// One bulk call (#2893) acts on each request it names, once, and answers a result for each,
/// in the order given: ignoring two of the three leaves the third as it was, and triaging two
/// again clears their triage, as Triage again does. A body with an action it doesn't know, or
/// IDs that aren't a list, is refused with 400, naming the field, and changes nothing.
#[tokio::test]
async fn a_bulk_call_acts_on_each_id_given_once_with_a_result_per_id() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let ignored = bulk(port, &token, "ignore", &[waiting, new]).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);
    assert_eq!(
        ignored.body["results"],
        json!([
            { "id": waiting, "ok": true, "error": null },
            { "id": new, "ok": true, "error": null },
        ])
    );
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Ignored, State::Ignored, State::Triaged]
    );

    let again = bulk(port, &token, "triage", &[waiting, fyi]).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body["results"].as_array().unwrap().len(), 2);
    let kept = Requests::load(&profile).unwrap();
    for id in [waiting, fyi] {
        assert_eq!(kept.get(id).unwrap().state, State::New, "{id}");
        assert!(kept.get(id).unwrap().triage.is_none(), "{id}");
    }
    assert_eq!(kept.get(new).unwrap().state, State::Ignored);

    for (body, field) in [
        (json!({ "action": "shred", "ids": [new] }), "action"),
        (json!({ "action": "unignore", "ids": new }), "ids"),
        (json!({ "action": "unignore", "ids": [3] }), "ids"),
        (
            json!({ "action": "unignore", "ids": [new], "all": true }),
            "bulk.all",
        ),
    ] {
        let refused = call(port, Some(&token), "POST", "/api/inbox/bulk", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(states(&profile, &[new]), [State::Ignored]);
    agent.shutdown().await;
}

/// An ID a bulk call (#2893) names twice is acted on once, with one result: stopping ignoring
/// a request given twice succeeds, where a second stop would be refused as not ignored.
#[tokio::test]
async fn a_duplicate_id_in_a_bulk_call_is_acted_on_once() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let waiting = &*seeded.waiting;

    let ignored = bulk(port, &token, "ignore", &[waiting]).await;
    assert_eq!(ignored.body["results"][0]["ok"], true, "{}", ignored.body);
    let back = bulk(port, &token, "unignore", &[waiting, waiting]).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(
        back.body["results"],
        json!([{ "id": waiting, "ok": true, "error": null }])
    );
    assert_eq!(states(&profile, &[waiting]), [State::Waiting]);
    agent.shutdown().await;
}

/// A bulk call (#2893) refuses an ID that isn't in the Inbox on its own, with why in its
/// result, and acts on the others it names.
#[tokio::test]
async fn an_unknown_id_in_a_bulk_call_is_refused_on_its_own() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new) = (&*seeded.waiting, &*seeded.new);

    let ignored = bulk(port, &token, "ignore", &[waiting, "0000aaaa", new]).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);
    let results = ignored.body["results"].as_array().unwrap();
    let oks: Vec<_> = results.iter().map(|r| (&r["id"], &r["ok"])).collect();
    assert_eq!(
        oks,
        [
            (&json!(waiting), &json!(true)),
            (&json!("0000aaaa"), &json!(false)),
            (&json!(new), &json!(true)),
        ]
    );
    let error = results[1]["error"].as_str().unwrap();
    assert!(error.contains("there is no request"), "{error}");
    assert_eq!(
        states(&profile, &[waiting, new]),
        [State::Ignored, State::Ignored]
    );
    agent.shutdown().await;
}

/// Stopping ignoring in bulk (#2893), as the Inbox's Undo does, brings each ignored request
/// back where its triage put it: one triaged act waits for the owner, one triaged fyi is
/// triaged. A request named that isn't ignored is refused on its own, and stays as it was.
#[tokio::test]
async fn a_bulk_unignore_brings_ignored_requests_back() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let ignored = bulk(port, &token, "ignore", &[waiting, fyi]).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);
    assert_eq!(
        states(&profile, &[waiting, fyi]),
        [State::Ignored, State::Ignored]
    );
    let back = bulk(port, &token, "unignore", &[waiting, new, fyi]).await;
    assert_eq!(back.status, 200, "{}", back.body);
    let oks: Vec<_> = back.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["ok"].as_bool().unwrap())
        .collect();
    assert_eq!(oks, [true, false, true]);
    let error = back.body["results"][1]["error"].as_str().unwrap();
    assert!(error.contains("isn't ignored"), "{error}");
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );
    agent.shutdown().await;
}

/// `POST /api/inbox/bulk` snoozing `ids` until `until` (#2621), on the web UI at `port`, as
/// the owner, `token`.
async fn snooze(port: u16, token: &str, until: Value, ids: &[&str]) -> Response {
    let body = json!({ "action": "snooze", "ids": ids, "until": until });
    call(port, Some(token), "POST", "/api/inbox/bulk", body).await
}

/// The IDs of `list`'s requests under `key`: `requests`, or `snoozed`.
fn ids_in(list: &Value, key: &str) -> Vec<String> {
    list[key]
        .as_array()
        .unwrap_or_else(|| panic!("no {key} in {list}"))
        .iter()
        .map(|request| request["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A bulk snooze (#2621) takes each request out of the Inbox's list and its counts until its
/// time, with a result per ID, and lists it apart with when it comes back; the snooze is kept
/// across a restart of the agent, and once its time passes the request is back in the list on
/// its own. A time that has passed, none, or `until` with another action is refused with 400,
/// naming `until`, and changes nothing.
#[tokio::test]
async fn a_bulk_snooze_hides_requests_until_their_time_even_across_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);
    let now_ms = proofkin::runs::unix_now() * 1000;
    let soon_ms = now_ms + 5_000;
    let later_ms = now_ms + HOUR * 1000;

    let later = snooze(port, &token, json!(later_ms), &[waiting]).await;
    assert_eq!(later.status, 200, "{}", later.body);
    assert_eq!(
        later.body["results"],
        json!([{ "id": waiting, "ok": true, "error": null }])
    );
    let soon = snooze(port, &token, json!(soon_ms), &[fyi, "0000aaaa"]).await;
    let oks: Vec<_> = soon.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_str().unwrap(), r["ok"].as_bool().unwrap()))
        .collect();
    assert_eq!(oks, [(fyi, true), ("0000aaaa", false)]);

    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(ids_in(&listed.body, "requests"), [new]);
    assert_eq!(ids_in(&listed.body, "snoozed"), [waiting, fyi]);
    assert_eq!(listed.body["snoozed"][0]["snoozed"]["until_ms"], later_ms);
    let counts = &listed.body["counts"];
    assert_eq!(
        (&counts["waiting"], &counts["triaged"]),
        (&json!(0), &json!(0))
    );

    for body in [
        json!({ "action": "snooze", "ids": [new], "until": now_ms - 1000 }),
        json!({ "action": "snooze", "ids": [new], "until": "tomorrow" }),
        json!({ "action": "snooze", "ids": [new] }),
        json!({ "action": "ignore", "ids": [new], "until": later_ms }),
    ] {
        let refused = call(port, Some(&token), "POST", "/api/inbox/bulk", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], "until", "{}", refused.body);
    }
    let kept = Requests::load(&profile).unwrap();
    assert_eq!(kept.get(new).unwrap().snoozed, None);
    assert_eq!(kept.get(new).unwrap().state, State::New);
    agent.shutdown().await;

    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert!(
        ids_in(&listed.body, "snoozed").contains(&waiting.to_owned()),
        "{}",
        listed.body
    );
    let left = soon_ms.saturating_sub(proofkin::runs::unix_now() * 1000);
    tokio::time::sleep(std::time::Duration::from_millis(left + 1_100)).await;
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(ids_in(&listed.body, "requests"), [new, fyi]);
    assert_eq!(ids_in(&listed.body, "snoozed"), [waiting]);
    assert_eq!(listed.body["counts"]["triaged"], 1);
    agent.shutdown().await;
}

/// A bulk unsnooze (#2621), the snooze's Undo, brings each snoozed request back into the
/// Inbox's list and its counts at once, with a result per ID; one not snoozed is refused on its
/// own.
#[tokio::test]
async fn a_bulk_unsnooze_brings_snoozed_requests_back() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let snoozed = snooze(port, &token, json!("activity"), &[waiting, fyi]).await;
    assert_eq!(snoozed.status, 200, "{}", snoozed.body);
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(ids_in(&listed.body, "requests"), [new]);
    assert_eq!(
        listed.body["snoozed"][0]["snoozed"]["until_ms"],
        Value::Null
    );

    let back = bulk(port, &token, "unsnooze", &[waiting, new, fyi]).await;
    assert_eq!(back.status, 200, "{}", back.body);
    let results = back.body["results"].as_array().unwrap();
    let oks: Vec<_> = results.iter().map(|r| r["ok"].as_bool().unwrap()).collect();
    assert_eq!(oks, [true, false, true]);
    let error = results[1]["error"].as_str().unwrap();
    assert!(error.contains("isn't snoozed"), "{error}");
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(ids_in(&listed.body, "requests"), [waiting, new, fyi]);
    assert_eq!(listed.body["snoozed"], json!([]));
    assert_eq!(listed.body["counts"]["waiting"], 1);
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );
    agent.shutdown().await;
}

/// Check the saved lines, not just the fields the audit reader knows how to deserialize.
fn assert_done_audit(profile: &Profile, from: &str, ids: &[&str]) {
    let log = std::fs::read_to_string(profile.audit_path()).unwrap();
    let entries: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|entry| entry.get("inbox_done").is_some())
        .collect();
    assert_eq!(entries.len(), 2, "{log}");
    for (entry, action) in entries.iter().zip(["done", "undone"]) {
        assert!(entry["ts_ms"].as_u64().unwrap() > 0);
        assert_eq!(
            *entry,
            json!({
                "ts_ms": entry["ts_ms"], "inbox_done": action, "from": from,
                "count": ids.len(), "requests": ids,
            })
        );
    }
}

#[test]
fn the_inbox_commands_mark_list_and_undo_done_and_audit_only_changed_ids() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let seeded = seed(&profile);
    let home = home.path();
    let (waiting, new) = (&*seeded.waiting, &*seeded.new);

    let (success, out, err) = inbox(home, "alice", &["done", waiting, "0000aaaa", new]);
    assert!(!success && err.contains("0000aaaa"), "{err}");
    assert!(out.contains(&format!("proofkin inbox undone {waiting} --profile alice")));
    assert!(!ok(home, "alice", &["list"]).contains(waiting));
    let listed = ok(home, "alice", &["list", "--state", "done"]);
    assert_eq!(listed.lines().count(), 2, "{listed}");
    for id in [waiting, new] {
        assert!(
            listed.contains(&format!("{id}  done by alice at ")),
            "{listed}"
        );
    }
    let all = ok(home, "alice", &["list", "--all", "--json"]);
    let all: Value = serde_json::from_str(&all).unwrap();
    let done = &all["requests"][1];
    assert_eq!(done["state"], "done");
    assert_eq!(done["done_by"], "alice");
    assert!(done["done_at"].is_string());

    ok(home, "alice", &["undone", waiting, new]);
    assert_eq!(
        states(&profile, &[waiting, new]),
        [State::Waiting, State::New]
    );
    assert_done_audit(&profile, "command_line", &[waiting, new]);
}

#[tokio::test]
async fn bulk_done_and_undone_restore_each_state_and_audit_only_changed_ids() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let marked = bulk(port, &token, "done", &[waiting, "0000aaaa", waiting, new]).await;
    assert_eq!(marked.status, 200, "{}", marked.body);
    let results = marked.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["ok"], false);
    assert_eq!(results[2]["ok"], true);
    let counted = counts(port, &token).await;
    assert_eq!(counted["needs_you"], 0);
    assert_eq!(counted["views"]["done"], 2);
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    let rows = listed.body["requests"].as_array().unwrap();
    for (id, prior) in [(waiting, "waiting"), (new, "new")] {
        let row = rows.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(row["state"], "done");
        assert_eq!(row["done_by"], "alice");
        assert_eq!(row["prior_state"], prior);
        chrono::DateTime::parse_from_rfc3339(row["done_at"].as_str().unwrap()).unwrap();
    }
    let again = bulk(port, &token, "done", &[waiting]).await;
    assert_eq!(again.body["results"][0]["ok"], false);
    let back = bulk(port, &token, "undone", &[waiting, fyi, new]).await;
    assert_eq!(back.status, 200, "{}", back.body);
    let results = back.body["results"].as_array().unwrap();
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["ok"], false);
    assert_eq!(results[2]["ok"], true);
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );
    assert_eq!(counts(port, &token).await["needs_you"], 1);
    assert_done_audit(&profile, "web_ui", &[waiting, new]);
    let path = "/api/audit?kind=inbox_done&by=you&from=web_ui";
    let audit = call(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(audit.body["entries"].as_array().unwrap().len(), 2);
    assert_eq!(audit.body["entries"][0]["inbox_done"], "undone");
    agent.shutdown().await;
}

#[tokio::test]
async fn the_done_filter_lists_newest_completion_first_not_newest_ask() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let earlier = proofkin::runs::unix_now() - 60;
    Requests::update(&profile, |requests| {
        requests.done_at(&seeded.new, earlier, &profile.name)
    })
    .unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let marked = bulk(port, &token, "done", &[&seeded.fyi]).await;
    assert_eq!(marked.body["results"][0]["ok"], true);
    let path = "/api/inbox?state=done";
    let listed = call(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["total"], 2);
    let rows = listed.body["items"].as_array().unwrap();
    assert_eq!(rows[0]["id"], seeded.fyi);
    assert_eq!(rows[1]["id"], seeded.new);
    for row in rows {
        assert_eq!(row["state"], "done");
        assert_eq!(row["done_by"], "alice");
        assert!(row["done_at"].is_string());
    }
    assert!(rows[0]["done_at"].as_str() > rows[1]["done_at"].as_str());
    let path = "/api/inbox?q=Budget";
    let found = call(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(found.body["items"][0]["id"], seeded.new);
    agent.shutdown().await;
}

/// `proofkin inbox archive` (#3523) archives one request, then more, and `list --state
/// archived` lists them; `unarchive` returns each to the state it had. `delete --state ignored`
/// deletes all the ignored requests and no other, printing how to undo it, and `undelete`
/// brings them back; deleting by ID too. An ID refused, such as one not in the Inbox, is said
/// on stderr and fails the command, while the others are done. The audit log notes each delete
/// and undo from the command line by the requests' IDs only.
#[test]
fn the_inbox_commands_archive_unarchive_delete_and_undo_a_delete() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let profile = Profile::open_in(&profiles, "alice").unwrap();
    let seeded = seed(&profile);
    let home = home.path();
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let archived = ok(home, "alice", &["archive", waiting]);
    assert!(
        archived.contains(&format!(
            "request {waiting} is archived; unarchive it with: proofkin inbox unarchive \
             {waiting} --profile alice"
        )),
        "{archived}"
    );
    let (done, out, err) = inbox(home, "alice", &["archive", new, "0000aaaa", fyi]);
    assert!(!done, "{out}");
    assert!(err.contains("0000aaaa"), "{err}");
    assert!(err.contains("1 of 3 requests refused"), "{err}");
    assert_eq!(states(&profile, &[waiting, new, fyi]), [State::Archived; 3]);
    let listed = ok(home, "alice", &["list", "--state", "archived"]);
    assert_eq!(listed.lines().count(), 3, "{listed}");
    let back = ok(home, "alice", &["unarchive", waiting, new, fyi]);
    assert!(
        back.contains(&format!("request {waiting} is no longer archived: waiting")),
        "{back}"
    );
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );

    ok(home, "alice", &["ignore", waiting]);
    ok(home, "alice", &["ignore", fyi]);
    let deleted = ok(home, "alice", &["delete", "--state", "ignored"]);
    assert!(
        deleted.contains(&format!("request {waiting} is deleted")),
        "{deleted}"
    );
    assert!(deleted.contains("undo within 10 minutes with: proofkin inbox undelete "));
    let left = Requests::load(&profile).unwrap();
    let left: Vec<&str> = left.requests.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(left, [new]);
    let back = ok(home, "alice", &["undelete", waiting, fyi]);
    assert!(back.contains(&format!("request {fyi} is back")), "{back}");
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Ignored, State::New, State::Ignored]
    );
    let deleted = ok(home, "alice", &["delete", new]);
    assert!(
        deleted.contains(&format!(
            "undo within 10 minutes with: proofkin inbox undelete {new} --profile alice"
        )),
        "{deleted}"
    );
    let (done, _, err) = inbox(home, "alice", &["delete", "--state", "waiting"]);
    assert!(!done && err.contains("only ignored"), "{err}");

    use proofkin::audit::{InboxDeleteEvent, InboxFrom};
    let noted = inbox_deletes(&profile);
    let events: Vec<_> = noted.iter().map(|r| (r.inbox_delete, r.count)).collect();
    assert_eq!(
        events,
        [
            (InboxDeleteEvent::Deleted, 2),
            (InboxDeleteEvent::Undone, 2),
            (InboxDeleteEvent::Deleted, 1),
        ]
    );
    assert!(noted.iter().all(|r| r.from == InboxFrom::CommandLine));
    assert_eq!(noted[0].state.as_deref(), Some("ignored"));
    assert_eq!(noted[2].requests, [new]);
    let audit = std::fs::read_to_string(profile.audit_path()).unwrap();
    assert!(
        !audit.contains("Ada") && !audit.contains("Budget"),
        "{audit}"
    );
}

/// `GET /api/inbox/counts` (#3523) on the web UI at `port`, as the owner, `token`: its answer.
async fn counts(port: u16, token: &str) -> Value {
    let counted = call(port, Some(token), "GET", "/api/inbox/counts", Value::Null).await;
    assert_eq!(counted.status, 200, "{}", counted.body);
    counted.body
}

#[tokio::test]
async fn the_inbox_counts_report_when_the_last_repository_is_turned_off() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    seed(&profile);
    let looked = json!({
        "teams": { "last": 41000 },
        "github": { "last": 42000 },
        "azure_boards": { "last": 43000 },
    });
    let path = proofkin::inbox::sources::State::path(&profile);
    std::fs::write(path, looked.to_string()).unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let before = counts(port, &token).await;
    assert_eq!(before["on"], true);
    let off = json!({ "repo": WIDGETS, "on": false });
    let set = call(port, owner, "PUT", "/api/inbox/repos", off).await;
    assert_eq!(set.status, 200, "{}", set.body);

    let after = counts(port, &token).await;
    assert_eq!(after["needs_you"], before["needs_you"]);
    let state = call(port, owner, "GET", "/api/state", Value::Null).await;
    let list = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(list.body["on"], false);
    assert_eq!(list.body["sources"][0]["stale"], true);
    assert_eq!(list.body["sources"][1]["stale"], false, "never checked");
    for status in [
        &after,
        &state.body["counts"]["inbox"],
        &list.body["attention"],
    ] {
        assert_eq!(status["on"], false, "{status}");
        // Azure Boards is disabled; its later checkpoint doesn't count.
        assert_eq!(status["last_checked_ms"], 42_000_000, "{status}");
    }
    agent.shutdown().await;
}

/// The views `counts` counts requests in that have any (#3523), with how many, by name.
fn views_with_any(counts: &Value) -> Vec<(String, u64)> {
    let mut views: Vec<(String, u64)> = (counts["views"].as_object().unwrap().iter())
        .filter(|(_, n)| n.as_u64() != Some(0))
        .map(|(view, n)| (view.clone(), n.as_u64().unwrap()))
        .collect();
    views.sort();
    views
}

/// The Inbox deletes and undos `profile`'s audit log notes (#3523), oldest first.
fn inbox_deletes(profile: &Profile) -> Vec<proofkin::audit::InboxDeleteRecord> {
    let records = proofkin::audit::AuditLog::read_records(&profile.audit_path(), 1_000).unwrap();
    (records.into_iter())
        .filter_map(|record| match record {
            proofkin::audit::AuditRecord::InboxDelete(record) => Some(*record),
            _ => None,
        })
        .collect()
}

/// A bulk archive (#3523) moves one request, then many, to the Archived view, with a result
/// per ID, and out of every other view and count, the count of what needs the owner too, as
/// `GET /api/inbox/counts` serves them without the list; one archived already, or not in the
/// Inbox, is refused on its own, with why. A bulk unarchive returns one, then many, each to the
/// state it had, and refuses one not archived.
#[tokio::test]
async fn a_bulk_archive_moves_requests_to_the_archived_view_until_unarchived() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let before = counts(port, &token).await;
    assert_eq!(before["needs_you"], 1, "{before}");
    assert_eq!(before["undo_ms"], 600_000, "{before}");
    let all = [("new", 1), ("triaged", 1), ("waiting", 1)];
    let all: Vec<(String, u64)> = all.iter().map(|(v, n)| ((*v).to_owned(), *n)).collect();
    assert_eq!(views_with_any(&before), all);

    let one = bulk(port, &token, "archive", &[waiting]).await;
    assert_eq!(one.status, 200, "{}", one.body);
    assert_eq!(
        one.body["results"],
        json!([{ "id": waiting, "ok": true, "error": null }])
    );
    let counted = counts(port, &token).await;
    assert_eq!(counted["needs_you"], 0, "{counted}");
    assert_eq!(counted["counts"]["waiting"], 0, "{counted}");
    let many = bulk(port, &token, "archive", &[new, waiting, "0000aaaa", fyi]).await;
    assert_eq!(many.status, 200, "{}", many.body);
    let results = many.body["results"].as_array().unwrap();
    let oks: Vec<_> = results.iter().map(|r| r["ok"].as_bool().unwrap()).collect();
    assert_eq!(oks, [true, false, false, true]);
    let error = results[1]["error"].as_str().unwrap();
    assert!(error.contains("is archived already"), "{error}");
    let error = results[2]["error"].as_str().unwrap();
    assert!(error.contains("there is no request"), "{error}");
    assert_eq!(states(&profile, &[waiting, new, fyi]), [State::Archived; 3]);
    let counted = counts(port, &token).await;
    assert_eq!(views_with_any(&counted), [("archived".to_owned(), 3)]);
    assert_eq!(
        counted["counts"],
        json!({ "waiting": 0, "new": 0, "triaged": 0, "ignored": 0 })
    );
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.body["views"], counted["views"], "{}", listed.body);
    assert_eq!(listed.body["undo_ms"], 600_000, "{}", listed.body);

    let one = bulk(port, &token, "unarchive", &[waiting]).await;
    assert_eq!(one.body["results"][0]["ok"], true, "{}", one.body);
    assert_eq!(states(&profile, &[waiting]), [State::Waiting]);
    let many = bulk(port, &token, "unarchive", &[new, waiting, fyi]).await;
    let oks: Vec<_> = (many.body["results"].as_array().unwrap().iter())
        .map(|r| r["ok"].as_bool().unwrap())
        .collect();
    assert_eq!(oks, [true, false, true]);
    let error = many.body["results"][1]["error"].as_str().unwrap();
    assert!(error.contains("isn't archived"), "{error}");
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );
    assert_eq!(views_with_any(&counts(port, &token).await), all);
    agent.shutdown().await;
}

/// A bulk delete (#3523) takes one request, then many, out of the list and every count at
/// once, deleted requests counting in no view, and answers how long it can be undone; a bulk
/// undelete within that time brings one, then many, back as they were. Once the Undo window
/// ended, undelete is refused. The audit log notes each delete and undo by how many and the
/// requests' IDs, never what they say.
#[tokio::test]
async fn a_bulk_delete_is_undone_within_its_window_and_audited_by_ids_only() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);

    let now_ms = proofkin::runs::unix_now() * 1000;
    let one = bulk(port, &token, "delete", &[waiting]).await;
    assert_eq!(one.status, 200, "{}", one.body);
    assert_eq!(
        one.body["results"],
        json!([{ "id": waiting, "ok": true, "error": null }])
    );
    assert_eq!(one.body["undo_ms"], 600_000);
    let until = one.body["undo_until_ms"].as_u64().unwrap();
    assert!(
        (now_ms + 600_000..now_ms + 605_000).contains(&until),
        "{}",
        one.body
    );
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(ids_in(&listed.body, "requests"), [new, fyi]);
    let counted = counts(port, &token).await;
    assert_eq!(counted["needs_you"], 0, "{counted}");
    let left = [("new".to_owned(), 1), ("triaged".to_owned(), 1)];
    assert_eq!(views_with_any(&counted), left);
    let back = bulk(port, &token, "undelete", &[waiting]).await;
    assert_eq!(back.body["results"][0]["ok"], true, "{}", back.body);
    assert_eq!(states(&profile, &[waiting]), [State::Waiting]);
    let again = bulk(port, &token, "undelete", &[waiting]).await;
    let error = again.body["results"][0]["error"].as_str().unwrap();
    assert!(error.contains("isn't deleted"), "{error}");

    let many = bulk(port, &token, "delete", &[new, fyi, "0000aaaa"]).await;
    let oks: Vec<_> = (many.body["results"].as_array().unwrap().iter())
        .map(|r| r["ok"].as_bool().unwrap())
        .collect();
    assert_eq!(oks, [true, true, false]);
    assert_eq!(
        views_with_any(&counts(port, &token).await),
        [("waiting".to_owned(), 1)]
    );
    let back = bulk(port, &token, "undelete", &[new, fyi]).await;
    assert_eq!(
        back.body["results"],
        json!([
            { "id": new, "ok": true, "error": null },
            { "id": fyi, "ok": true, "error": null },
        ])
    );
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Waiting, State::New, State::Triaged]
    );

    let late = bulk(port, &token, "delete", &[fyi]).await;
    assert_eq!(late.body["results"][0]["ok"], true, "{}", late.body);
    Requests::update(&profile, |requests| {
        requests.deleted[0].at -= 601;
        Ok(())
    })
    .unwrap();
    let refused = bulk(port, &token, "undelete", &[fyi]).await;
    assert_eq!(refused.body["results"][0]["ok"], false, "{}", refused.body);
    assert!(Requests::load(&profile).unwrap().get(fyi).is_none());

    use proofkin::audit::{InboxDeleteEvent::*, InboxFrom};
    let noted: Vec<_> = (inbox_deletes(&profile).into_iter())
        .map(|r| (r.inbox_delete, r.count, r.requests, r.state, r.from))
        .collect();
    let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let web = InboxFrom::WebUi;
    assert_eq!(
        noted,
        [
            (Deleted, 1, ids(&[waiting]), None, web),
            (Undone, 1, ids(&[waiting]), None, web),
            (Deleted, 2, ids(&[new, fyi]), None, web),
            (Undone, 2, ids(&[new, fyi]), None, web),
            (Deleted, 1, ids(&[fyi]), None, web),
        ]
    );
    let audit = std::fs::read_to_string(profile.audit_path()).unwrap();
    for text in ["Ada", "Review?", "Ben", "Budget", "Release notes"] {
        assert!(!audit.contains(text), "{text} in {audit}");
    }
    agent.shutdown().await;
}

/// A bulk delete of a whole state (#3523), `state` in place of `ids`, deletes all the ignored
/// requests and no other, notes in the audit log how many, their IDs and the state, and can be
/// undone. `state` naming a state not deleted whole, with `ids`, or with another action, and a
/// delete naming neither, are refused with 400, naming the field, and change nothing.
#[tokio::test]
async fn a_bulk_delete_of_all_ignored_requests_deletes_only_those() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let (waiting, new, fyi) = (&*seeded.waiting, &*seeded.new, &*seeded.fyi);
    let ignored = bulk(port, &token, "ignore", &[waiting, fyi]).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);

    for (body, field) in [
        (json!({ "action": "delete", "state": "waiting" }), "state"),
        (json!({ "action": "delete", "state": 3 }), "state"),
        (
            json!({ "action": "delete", "state": "ignored", "ids": [new] }),
            "ids",
        ),
        (json!({ "action": "archive", "state": "ignored" }), "state"),
        (json!({ "action": "delete" }), "ids"),
    ] {
        let refused = call(port, Some(&token), "POST", "/api/inbox/bulk", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(Requests::load(&profile).unwrap().requests.len(), 3);
    assert!(inbox_deletes(&profile).is_empty());

    let body = json!({ "action": "delete", "state": "ignored" });
    let deleted = call(port, Some(&token), "POST", "/api/inbox/bulk", body).await;
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    let mut gone: Vec<&str> = (deleted.body["results"].as_array().unwrap().iter())
        .map(|r| {
            assert_eq!(r["ok"], true, "{r}");
            r["id"].as_str().unwrap()
        })
        .collect();
    gone.sort_unstable();
    let mut both = [waiting, fyi];
    both.sort_unstable();
    assert_eq!(gone, both);
    let kept = Requests::load(&profile).unwrap();
    let left: Vec<&str> = kept.requests.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(left, [new]);
    assert!(deleted.body["undo_until_ms"].is_u64(), "{}", deleted.body);

    let noted = inbox_deletes(&profile);
    assert_eq!(noted.len(), 1, "{noted:?}");
    assert_eq!(noted[0].count, 2);
    assert_eq!(noted[0].state.as_deref(), Some("ignored"));
    let mut ids: Vec<&str> = noted[0].requests.iter().map(String::as_str).collect();
    ids.sort_unstable();
    assert_eq!(ids, both);
    assert!(
        noted[0]
            .describe()
            .contains("deleted all 2 ignored requests")
    );

    let back = bulk(port, &token, "undelete", &[waiting, fyi]).await;
    assert_eq!(back.body["results"][1]["ok"], true, "{}", back.body);
    assert_eq!(
        states(&profile, &[waiting, new, fyi]),
        [State::Ignored, State::New, State::Ignored]
    );
    agent.shutdown().await;
}

/// The Inbox's list says how each source stands (#2621): whether it is on, when it last
/// looked, and why that look failed, so a source that can't be read shows apart from an empty
/// Inbox; when the sources' checkpoints can't be read, it lists none and says why, rather than
/// seeming to read them all.
#[tokio::test]
async fn the_inbox_list_reports_a_source_that_failed_to_read() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    seed(&profile);
    let looked = json!({
        "teams": { "last": 1_800_000_000u64 },
        "github": {
            "last": 1_800_000_060u64,
            "failures": 2,
            "failed": {
                "why": "GitHub answered 502 on github.com",
                "at": 1_800_000_060u64,
            },
        },
    });
    let path = proofkin::inbox::sources::State::path(&profile);
    std::fs::write(&path, looked.to_string()).unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;

    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["sources_error"], Value::Null);
    let sources = listed.body["sources"].as_array().unwrap();
    let named: Vec<_> = sources
        .iter()
        .map(|s| s["source"].as_str().unwrap())
        .collect();
    assert_eq!(named, ["teams", "mail", "github", "azure-boards"]);
    assert_eq!(sources[0]["checked_ms"], 1_800_000_000_000u64);
    assert_eq!(sources[0]["error"], Value::Null);
    assert_eq!(sources[1]["checked_ms"], Value::Null);
    let github = &sources[2];
    assert_eq!(
        (&github["name"], &github["on"]),
        (&json!("GitHub"), &json!(true))
    );
    assert_eq!(github["error"]["at_ms"], 1_800_000_060_000u64);
    assert_eq!(github["error"]["partial"], false);
    assert_eq!(
        github["error"]["error"],
        "GitHub answered 502 on github.com"
    );
    assert_eq!(sources[3]["on"], false);

    std::fs::write(&path, "{ not json").unwrap();
    let listed = call(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["sources"], json!([]));
    assert!(listed.body["sources_error"].is_string(), "{}", listed.body);
    agent.shutdown().await;
}

/// While the handlers can't be read, the Inbox's list offers only the verdicts as the right
/// kind, and says why (`kinds_error`); a grade naming one of those verdicts is still saved,
/// while one naming a handler's kind fails, saving nothing (#2564, review).
#[tokio::test]
async fn a_grade_names_a_verdict_as_the_right_kind_while_the_handlers_cant_be_read() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    std::fs::write(Handlers::path(&profile), "{ not json").unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());

    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["kinds"], json!(["act", "fyi", "none"]));
    assert!(listed.body["kinds_error"].is_string(), "{}", listed.body);

    let one = format!("/api/inbox/requests/{}/grade", seeded.waiting);
    let review = json!({ "kind_right": false, "repo_right": true, "right_kind": "review" });
    let failed = call(port, owner, "POST", &one, review).await;
    assert_eq!(failed.status, 500, "{}", failed.body);
    let kept = Requests::load(&profile).unwrap();
    assert!(kept.get(&seeded.waiting).unwrap().grades.is_empty());

    let fyi = json!({ "kind_right": false, "repo_right": true, "right_kind": "FYI" });
    let graded = call(port, owner, "POST", &one, fyi).await;
    assert_eq!(graded.status, 200, "{}", graded.body);
    assert_eq!(graded.body["request"]["graded"]["right_kind"], "fyi");
    agent.shutdown().await;
}

/// What the Inbox's API says its source checked of who sent each request (#2624), by the
/// owner's organization's domain as her profile has it now: Ada, in Teams, is of the owner's
/// tenant; Ben's mail, from contoso.com, is checked of nothing until the owner's Work IQ account
/// (alice@contoso.com) says that domain is her organization's, then of her organization, in the
/// list and in the request in full; the GitHub notification is checked of nothing.
#[tokio::test]
async fn the_inbox_api_says_what_was_checked_of_each_sender_by_the_owners_domain() {
    let home = tempfile::tempdir().unwrap();
    let mut profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let standings = |listed: &Value| -> Vec<String> {
        listed["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let (from, standing) = (r["from"].as_str(), r["standing"].as_str());
                format!("{}: {}", from.unwrap(), standing.unwrap())
            })
            .collect()
    };
    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(
        standings(&listed.body),
        ["Ada: tenant", "Ben: unchecked", "Cy: unchecked"]
    );

    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("alice@contoso.com".into()),
            program: Some(home.path().join("no-workiq-cli")),
        },
        upn: "Alice@Contoso.com".into(),
        display_name: "Alice Example".into(),
        tenant_id: "contoso".into(),
        added: 0,
    });
    profile.save().unwrap();
    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(
        standings(&listed.body),
        ["Ada: tenant", "Ben: organization", "Cy: unchecked"]
    );
    let one = format!("/api/inbox/requests/{}", seeded.new);
    let full = call(port, owner, "GET", &one, Value::Null).await;
    assert_eq!(full.status, 200, "{}", full.body);
    assert_eq!(full.body["standing"], "organization");
    assert_eq!(
        full.body["text"],
        "Ben writes\nabout Budget \u{1b}[2J question"
    );
    agent.shutdown().await;
}

/// The Inbox's handlers' API (#2188) answers only the owner's own session, as the Inbox's
/// does: without a token, or with the token of agents connected over MCP or A2A, each route is
/// refused and changes nothing, answering a proposal (grading, editing, signing off, declining
/// or undoing it) too; on a digital worker's agent each is forbidden. The owner adds
/// a handler of her own kind, which approves at ask when she gives approving no policy, and
/// lists it with what a handler can be given; opting a repository in to approving on its own
/// answers the notice that her organization may require a human reviewer; a wrong field is
/// refused, named, and changes nothing; she changes the handler by its kind, in any case, and
/// removes it. Her handlers are kept across a restart of the agent, and each request shows its
/// handlers' runs and follows. Undoing a change a run made is refused, changing nothing, for a
/// run that isn't there (404) and for a proposal not named by its number (400). She lists her
/// handlers' follows, extends one by hours and runs, and stops it; an extension of nothing,
/// past 14 days from the follow's start, past 100 runs or with a field it doesn't take is
/// refused (400, named) and changes nothing; a follow that ended can't be stopped or extended
/// (409), and one that isn't there can't be stopped (404).
#[tokio::test]
async fn the_inbox_handlers_api_answers_only_the_owners_session_and_keeps_them_across_restarts() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let connected = call(port, owner, "POST", "/api/connect", Value::Null).await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    let integration = connected.body["token"].as_str().unwrap().to_owned();
    let review = json!({
        "kind": "review",
        "about": "Someone asks Alice to review a pull request",
        "instructions": "Look at the tests first.",
        "actions": { "review": "practice", "approve": null },
        "auto": "always",
        "follow": { "until": "pull-request-approved", "every_mins": 10 },
        "budget": { "model_calls_per_day": 20 },
    });
    let routes = [
        ("GET", "/api/inbox/actions", Value::Null),
        ("POST", "/api/inbox/actions", review.clone()),
        ("PUT", "/api/inbox/actions/review", json!({ "on": false })),
        ("DELETE", "/api/inbox/actions/review", Value::Null),
        ("GET", "/api/inbox/runs", Value::Null),
        (
            "POST",
            "/api/inbox/runs/0b1c2d3e/proposals/1/undo",
            Value::Null,
        ),
        (
            "POST",
            "/api/inbox/runs/0b1c2d3e/proposals/1/grade",
            json!({ "grade": "good" }),
        ),
        (
            "POST",
            "/api/inbox/runs/0b1c2d3e/proposals/1/edit",
            json!({ "text": "Thanks" }),
        ),
        (
            "POST",
            "/api/inbox/runs/0b1c2d3e/proposals/1/sign-off",
            json!({ "digest": "0a1b" }),
        ),
        (
            "POST",
            "/api/inbox/runs/0b1c2d3e/proposals/1/decline",
            Value::Null,
        ),
        ("GET", "/api/inbox/follows", Value::Null),
        ("POST", "/api/inbox/follows/0a1b2c3d/stop", Value::Null),
        (
            "POST",
            "/api/inbox/follows/0a1b2c3d/extend",
            json!({ "hours": 1 }),
        ),
    ];
    for token in [None, Some(integration.as_str())] {
        for (method, path, body) in &routes {
            let denied = call(port, token, method, path, body.clone()).await;
            assert_eq!(denied.status, 401, "{method} {path}: {}", denied.body);
        }
    }
    assert!(!Handlers::path(&profile).exists());

    let added = call(port, owner, "POST", "/api/inbox/actions", review).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.body["notice"], Value::Null);
    let handler = &added.body["handler"];
    assert_eq!(handler["kind"], "review");
    assert_eq!(handler["on"], true);
    assert_eq!(
        handler["actions"],
        json!({ "review": { "policy": "practice" }, "approve": { "policy": "ask" } })
    );
    assert_eq!(handler["auto"], "always");
    assert_eq!(
        handler["follow"],
        json!({
            "until": "pull-request-approved", "every_mins": 10, "for_hours": 72, "max_runs": 10,
        })
    );
    assert_eq!(
        handler["budget"],
        json!({ "model_calls_per_day": 20, "workiq_calls_per_day": 50, "looks_per_day": 300 })
    );
    let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let about = &listed.body["handlers"][0]["about_shown"];
    assert_eq!(about, "Someone asks Alice to review a pull request");
    let actions = listed.body["actions"].as_array().unwrap();
    let approve = actions.iter().find(|a| a["action"] == "approve").unwrap();
    assert_eq!(approve["policy"], "ask");
    assert_eq!(
        listed.body["policies"],
        json!(["off", "practice", "ask", "auto"])
    );

    // Opting widgets in to approving on its own answers the notice the web UI and the CLI show.
    let opt_in = json!({
        "actions": {
            "review": "practice",
            "approve": { "policy": "ask", "repos": { WIDGETS: "auto" } },
        },
    });
    let opted = call(port, owner, "PUT", "/api/inbox/actions/review", opt_in).await;
    assert_eq!(opted.status, 200, "{}", opted.body);
    let notice = opted.body["notice"].as_str().unwrap_or_default();
    let approves = format!("now approves pull requests on its own, in your name, in {WIDGETS}");
    assert!(notice.contains(&approves), "{}", opted.body);
    let human = "Your organization may require a human reviewer";
    assert!(notice.contains(human), "{}", opted.body);

    // #2622: widgets' own approving is set for it; Reset removes it, and refuses it once gone.
    let origins = opted.body["handler"]["policy_origins"].as_array().unwrap();
    let approve = origins.iter().find(|o| o["action"] == "approve").unwrap();
    assert_eq!(
        approve["repos"][0]["origin"]["shown"],
        "Set for this repository"
    );
    let reset = "/api/inbox/actions/review/reset";
    let widgets = json!({ "action": "approve", "repo": WIDGETS });
    let back = call(port, owner, "POST", reset, widgets.clone()).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(
        back.body["handler"]["actions"]["approve"],
        json!({ "policy": "ask" })
    );
    let again = call(port, owner, "POST", reset, widgets).await;
    assert_eq!((again.status, &again.body["field"]), (400, &json!("repo")));
    let unknown = json!({ "action": "merge" });
    let wrong = call(port, owner, "POST", reset, unknown).await;
    assert_eq!(
        (wrong.status, &wrong.body["field"]),
        (400, &json!("action"))
    );
    let opt_in = json!({
        "actions": {
            "review": "practice",
            "approve": { "policy": "ask", "repos": { WIDGETS: "auto" } },
        },
    });
    let opted = call(port, owner, "PUT", "/api/inbox/actions/review", opt_in).await;
    assert_eq!(opted.status, 200, "{}", opted.body);

    let kept = std::fs::read(Handlers::path(&profile)).unwrap();
    let deploy = |more: Value| {
        let mut body = json!({
            "kind": "deploy", "about": "Deploys", "actions": { "reply": "practice" },
        });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    for (body, field) in [
        (deploy(json!({ "kind": "fyi" })), "kind"),
        (deploy(json!({ "kind": "Review" })), "kind"),
        (deploy(json!({ "about": "" })), "about"),
        (
            deploy(json!({ "actions": { "merge": "auto" } })),
            "actions.merge",
        ),
        (
            deploy(json!({ "actions": { "approve": "auto" } })),
            "actions",
        ),
        (deploy(json!({ "mcp": { "workiq": ["search"] } })), "mcp"),
        (
            deploy(json!({ "follow": { "until": "mail-answered", "every_mins": 1 } })),
            "follow.every_mins",
        ),
        (
            deploy(json!({ "budget": { "looks_per_day": 0 } })),
            "budget.looks_per_day",
        ),
        (deploy(json!({ "colour": "blue" })), "handler.colour"),
    ] {
        let refused = call(port, owner, "POST", "/api/inbox/actions", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), kept);

    let change = json!({ "on": false, "instructions": "Check the tests." });
    let set = call(port, owner, "PUT", "/api/inbox/actions/REVIEW", change).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.body["handler"]["on"], false);
    assert_eq!(set.body["handler"]["instructions"], "Check the tests.");
    assert_eq!(set.body["notice"], Value::Null);
    let budget = json!({ "budget": { "model_calls_per_day": 0 } });
    let wrong = call(port, owner, "PUT", "/api/inbox/actions/review", budget).await;
    assert_eq!(
        (wrong.status, &wrong.body["field"]),
        (400, &json!("budget.model_calls_per_day"))
    );
    let none = json!({ "on": true });
    let missing = call(port, owner, "PUT", "/api/inbox/actions/deploy", none).await;
    assert_eq!(
        (missing.status, &missing.body["field"]),
        (404, &json!("kind"))
    );
    let runs = call(port, owner, "GET", "/api/inbox/runs", Value::Null).await;
    assert_eq!(runs.body, json!({ "runs": [] }));
    let undo = "/api/inbox/runs/0b1c2d3e/proposals/1/undo";
    let unknown = call(port, owner, "POST", undo, Value::Null).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert_eq!(unknown.body["error"], "there is no run \"0b1c2d3e\"");
    let undo = "/api/inbox/runs/0b1c2d3e/proposals/first/undo";
    let unnumbered = call(port, owner, "POST", undo, Value::Null).await;
    assert_eq!(
        (unnumbered.status, &unnumbered.body["field"]),
        (400, &json!("n"))
    );

    let follows = call(port, owner, "GET", "/api/inbox/follows", Value::Null).await;
    assert_eq!(follows.body, json!({ "follows": [] }), "{}", follows.body);
    let now = proofkin::runs::unix_now();
    let followed: Followed = serde_json::from_value(json!({
        "id": "0a1b2c3d", "handler": "review", "request": seeded.waiting,
        "thing": { "kind": "pull-request", "repo": WIDGETS, "number": 12 },
        "until": "pull-request-approved", "every_mins": 10, "max_runs": 5,
        "started": now, "deadline": now + HOUR, "status": "following",
    }))
    .unwrap();
    Follows::update(&profile, |follows| {
        follows.follows.push(followed);
        Ok(())
    })
    .unwrap();
    let listed = call(port, owner, "GET", "/api/inbox/follows", Value::Null).await;
    let follow = &listed.body["follows"][0];
    assert_eq!(follow["id"], "0a1b2c3d", "{}", listed.body);
    assert_eq!(follow["what"], format!("pull request {WIDGETS}#12"));
    assert_eq!(follow["status"], "following");
    assert_eq!(follow["deadline_ms"], (now + HOUR) * 1000);
    let extend = "/api/inbox/follows/0a1b2c3d/extend";
    let kept = std::fs::read(Follows::path(&profile)).unwrap();
    for (body, field) in [
        (json!({}), "hours"),
        (json!({ "hours": 14 * 24 }), "hours"),
        (json!({ "hours": "one" }), "hours"),
        (json!({ "runs": 96 }), "runs"),
        (json!({ "days": 1 }), "follow.days"),
    ] {
        let refused = call(port, owner, "POST", extend, body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(std::fs::read(Follows::path(&profile)).unwrap(), kept);
    let more = json!({ "hours": 2, "runs": 1 });
    let extended = call(port, owner, "POST", extend, more).await;
    assert_eq!(extended.status, 200, "{}", extended.body);
    assert_eq!(
        extended.body["follow"]["deadline_ms"],
        (now + 3 * HOUR) * 1000
    );
    assert_eq!(extended.body["follow"]["max_runs"], 6);
    let stop = "/api/inbox/follows/0a1b2c3d/stop";
    let stopped = call(port, owner, "POST", stop, Value::Null).await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(stopped.body["follow"]["status"], "stopped");
    let again = call(port, owner, "POST", stop, Value::Null).await;
    assert_eq!(again.status, 409, "{}", again.body);
    let late = call(port, owner, "POST", extend, json!({ "hours": 1 })).await;
    assert_eq!(late.status, 409, "{}", late.body);
    let unknown = "/api/inbox/follows/ffffffff/stop";
    let missing = call(port, owner, "POST", unknown, Value::Null).await;
    assert_eq!(missing.status, 404, "{}", missing.body);

    let one = format!("/api/inbox/requests/{}", seeded.waiting);
    let request = call(port, owner, "GET", &one, Value::Null).await;
    assert_eq!(request.body["runs"], json!([]), "{}", request.body);
    let follows = &request.body["follows"];
    assert_eq!(follows[0]["id"], "0a1b2c3d", "{}", request.body);
    assert_eq!(follows[0]["status"], "stopped");
    agent.shutdown().await;

    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    let handler = &listed.body["handlers"][0];
    assert_eq!(handler["kind"], "review", "{}", listed.body);
    assert_eq!(handler["on"], false);
    assert_eq!(handler["instructions"], "Check the tests.");
    let removed = call(
        port,
        owner,
        "DELETE",
        "/api/inbox/actions/review",
        Value::Null,
    )
    .await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.body["removed"]["kind"], "review");
    assert_eq!(removed.body["handlers"]["handlers"], json!([]));
    let again = call(
        port,
        owner,
        "DELETE",
        "/api/inbox/actions/review",
        Value::Null,
    )
    .await;
    assert_eq!(again.status, 404, "{}", again.body);
    agent.shutdown().await;

    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    let (worker, port, token) = web_ui(home.path(), &helper).await;
    for (method, path, body) in &routes {
        let refused = call(port, Some(&token), method, path, body.clone()).await;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
        let error = refused.body["error"].as_str().unwrap();
        assert!(error.contains("is a digital worker of 'alice'"), "{error}");
    }
    worker.shutdown().await;
}

/// The Rule of Two (#2668) through the web UI's API: the preview takes a handler as adding one
/// does and answers its legs without adding it. Taking requests in Teams, with Work IQ and
/// replying at auto, it has all three, so auto acts as ask, and it says how to drop each leg;
/// with replying in practice and only its plan at auto, it still acts outside Proofkin. A
/// field a handler doesn't take is refused, and only the owner's session gets an answer. Each
/// handler the API answers carries its legs.
#[tokio::test]
async fn the_rule_of_two_api_previews_a_handlers_legs_and_each_handler_carries_them() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let path = "/api/inbox/actions/rule-of-two";
    let three = json!({
        "kind": "questions",
        "places": ["one-on-one", "github"],
        "mcp": { "workiq": ["ask_work_iq"] },
        "actions": { "reply": "auto" },
    });
    let denied = call(port, None, "POST", path, three.clone()).await;
    assert_eq!(denied.status, 401, "{}", denied.body);

    let previewed = call(port, owner, "POST", path, three).await;
    assert_eq!(previewed.status, 200, "{}", previewed.body);
    assert_eq!(
        previewed.body,
        json!({
            "untrusted": true, "private": true, "outside": true, "acts_as_ask": true,
            "drop": ["untick Teams", "remove Work IQ", "Reply → Practice"],
        })
    );
    assert!(
        !Handlers::path(&profile).exists(),
        "the preview adds nothing"
    );
    let plan_only = json!({
        "places": ["one-on-one"],
        "mcp": { "workiq": ["ask_work_iq"] },
        "actions": { "reply": "practice", "plan": "auto" },
    });
    let previewed = call(port, owner, "POST", path, plan_only).await;
    assert_eq!(previewed.status, 200, "{}", previewed.body);
    assert_eq!(
        previewed.body,
        json!({
            "untrusted": true, "private": true, "outside": true, "acts_as_ask": true,
            "drop": ["untick Teams", "remove Work IQ", "Plan → Practice"],
        })
    );
    let unknown = call(port, owner, "POST", path, json!({ "colour": "red" })).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);

    let review = json!({
        "kind": "review",
        "about": "Pull requests someone asks me to review.",
        "places": ["github"],
        "actions": { "review": "auto" },
    });
    let added = call(port, owner, "POST", "/api/inbox/actions", review).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let legs = json!({
        "untrusted": false, "private": false, "outside": true, "acts_as_ask": false,
        "drop": ["Review → Practice"],
    });
    assert_eq!(added.body["handler"]["rule_of_two"], legs);
    let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    assert_eq!(listed.body["handlers"][0]["rule_of_two"], legs);
    agent.shutdown().await;
}

/// #2189's settings through the web UI's API: the built-ins' list gives what a pr-review
/// handler starts with (in practice, replying and reviewing on its own and approving at ask
/// once live, its follow) and its own settings' defaults, with the places a handler may take
/// requests in. The owner adds the handler from its built-in with where it takes requests and
/// some of its settings; each setting a change gives changes only itself, and null puts one
/// back at its default. Taken live, with where its real posts go confirmed, approving on its own
/// in widgets, with its follow changed,
/// it answers the notice that her organization may require a human reviewer. A wrong mode,
/// place or setting is refused, naming its field, and changes nothing. All of it is kept across
/// a restart of the agent and goes by its policies as kept. Its follow of a pull request lists
/// with where it stands, its next look and its deadline: extended through the API, it isn't due
/// at its old deadline but at its new one; stopped, it looks no more.
#[tokio::test]
async fn the_pr_review_handlers_settings_and_follows_are_changed_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let path = "/api/inbox/actions/pr-review";

    let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let builtins = listed.body["builtins"].as_array().unwrap();
    let reviews = builtins.iter().find(|b| b["name"] == "pr-review").unwrap();
    assert_eq!(reviews["mode"], "practice");
    let actions = json!({
        "reply": { "policy": "auto" }, "review": { "policy": "auto" }, "approve": { "policy": "ask" },
    });
    assert_eq!(reviews["actions"], actions);
    let follow = json!({
        "until": "pull-request-approved", "every_mins": 10, "for_hours": 72, "max_runs": 5,
    });
    assert_eq!(reviews["follow"], follow);
    let defaults = json!({ "max_lines": 1500, "max_files": 60, "max_reviews_per_day": 3 });
    assert_eq!(reviews["settings"], defaults);
    let places: Vec<&str> = listed.body["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|place| place["place"].as_str().unwrap())
        .collect();
    let all = [
        "one-on-one",
        "group-chats",
        "channels",
        "mail",
        "github",
        "azure-devops",
    ];
    assert_eq!(places, all);

    let add = json!({
        "kind": "pr-review", "builtin": "pr-review", "places": ["one-on-one", "group-chats"],
        "settings": { "max_lines": 800, "tone": "friendly" },
    });
    let added = call(port, owner, "POST", "/api/inbox/actions", add).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let handler = &added.body["handler"];
    assert_eq!(handler["mode"], "practice");
    assert_eq!(handler["places"], json!(["one-on-one", "group-chats"]));
    assert_eq!(
        (&handler["actions"], &handler["follow"]),
        (&actions, &follow)
    );
    assert_eq!(
        handler["settings"],
        json!({ "max_lines": 800, "tone": "friendly" })
    );
    let shown = json!([
        { "name": "size limit", "value": "800 lines and 60 files" },
        { "name": "squad", "value": "each repository's, by its plan conventions" },
        { "name": "reviews", "value": "3 times a day at most" },
        { "name": "tone", "value": "friendly" },
    ]);
    assert_eq!(handler["settings_shown"], shown);
    assert_eq!(added.body["notice"], Value::Null);

    let change = json!({
        "settings": { "max_reviews_per_day": 2, "squad": "#devboxes", "max_lines": null },
    });
    let set = call(port, owner, "PUT", path, change).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let kept = json!({ "tone": "friendly", "max_reviews_per_day": 2, "squad": "#devboxes" });
    assert_eq!(set.body["handler"]["settings"], kept);

    let live = json!({
        "mode": "live", "places": null,
        "actions": {
            "reply": "auto", "review": "auto",
            "approve": { "policy": "ask", "repos": { WIDGETS: "auto" } },
        },
        "follow": { "until": "pull-request-merged", "every_mins": 30, "for_hours": 48, "max_runs": 3 },
    });
    // Going live posts for real: it is confirmed with where its real posts go, as shown.
    let unconfirmed = call(port, owner, "PUT", path, live.clone()).await;
    assert_eq!(unconfirmed.status, 400, "{}", unconfirmed.body);
    let mut live = live;
    live["destination"] = unconfirmed.body["destination"].clone();
    let set = call(port, owner, "PUT", path, live).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let notice = set.body["notice"].as_str().unwrap_or_default();
    let approves = format!("now approves pull requests on its own, in your name, in {WIDGETS}");
    assert!(notice.contains(&approves), "{}", set.body);
    assert!(
        notice.contains("Your organization may require a human reviewer"),
        "{}",
        set.body
    );
    let handler = &set.body["handler"];
    assert_eq!(
        (&handler["mode"], &handler["places"]),
        (&json!("live"), &json!([]))
    );
    assert_eq!(handler["settings"], kept);

    let file = std::fs::read(Handlers::path(&profile)).unwrap();
    for (body, field) in [
        (json!({ "mode": "sometimes" }), "mode"),
        (json!({ "places": [] }), "places"),
        (json!({ "places": ["chats"] }), "places"),
        (
            json!({ "settings": { "max_lines": 0 } }),
            "settings.max_lines",
        ),
        (json!({ "settings": { "tone": "loud" } }), "settings"),
        (json!({ "settings": "friendly" }), "settings"),
    ] {
        let refused = call(port, owner, "PUT", path, body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), file);
    agent.shutdown().await;

    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    let handler = &listed.body["handlers"][0];
    assert_eq!(
        (&handler["mode"], &handler["settings"]),
        (&json!("live"), &kept)
    );
    assert_eq!(
        handler["follow"]["until"], "pull-request-merged",
        "{handler}"
    );
    let handlers = Handlers::load(&profile).unwrap();
    let handler = handlers.get("pr-review").unwrap();
    assert_eq!(
        handler.policy(ActionKind::Approve, Some(WIDGETS)),
        Policy::Auto
    );
    assert_eq!(handler.policy(ActionKind::Review, None), Policy::Auto);

    let now = proofkin::runs::unix_now();
    let followed: Followed = serde_json::from_value(json!({
        "id": "0a1b2c3d", "handler": "pr-review", "request": seeded.waiting,
        "thing": { "kind": "pull-request", "repo": WIDGETS, "number": 12 },
        "until": "pull-request-merged", "every_mins": 30, "max_runs": 3,
        "started": now, "deadline": now + HOUR, "status": "following", "runs": 1, "looks": 2,
        "looked": now, "next": now + 1800, "seen": { "at": now, "facts": { "state": "open" } },
    }))
    .unwrap();
    Follows::update(&profile, |follows| {
        follows.follows.push(followed);
        Ok(())
    })
    .unwrap();
    let listed = call(port, owner, "GET", "/api/inbox/follows", Value::Null).await;
    let follow = &listed.body["follows"][0];
    assert_eq!(follow["handler"], "pr-review", "{}", listed.body);
    assert_eq!(follow["status"], "following");
    assert_eq!(follow["next_ms"], (now + 1800) * 1000);
    assert_eq!(follow["deadline_ms"], (now + HOUR) * 1000);
    let extend = "/api/inbox/follows/0a1b2c3d/extend";
    let extended = call(
        port,
        owner,
        "POST",
        extend,
        json!({ "hours": 2, "runs": 2 }),
    )
    .await;
    assert_eq!(extended.status, 200, "{}", extended.body);
    assert_eq!(
        extended.body["follow"]["deadline_ms"],
        (now + 3 * HOUR) * 1000
    );
    assert_eq!(extended.body["follow"]["max_runs"], 5);
    let kept = Follows::load(&profile).unwrap().follows[0].clone();
    assert!(!kept.due(now + HOUR, true), "not at its old deadline");
    assert!(kept.due(now + 3 * HOUR, true), "at its new one");
    let stop = "/api/inbox/follows/0a1b2c3d/stop";
    let stopped = call(port, owner, "POST", stop, Value::Null).await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(stopped.body["follow"]["status"], "stopped");
    assert_eq!(stopped.body["follow"]["why"], "stopped by you");
    let kept = Follows::load(&profile).unwrap().follows[0].clone();
    assert_eq!(kept.status, FollowStatus::Stopped);
    assert!(!kept.due(now + 3 * HOUR, false), "it looks no more");
    agent.shutdown().await;
}

/// Going live posts for real (#2623): the handlers API lists where each handler's real posts
/// would go, and as whom, and takes a practicing handler live only with that destination
/// confirmed as it is now. Without it the change is refused (400, naming `destination`), and
/// with one the owner was shown before its actions changed it is refused too (409); each
/// refusal answers the current destination and changes nothing. With the current one it goes
/// live. Changes that keep it practicing, or that it makes once live, need none.
#[tokio::test]
async fn going_live_through_the_api_is_refused_unless_the_current_destination_is_confirmed() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let path = "/api/inbox/actions/pr-review";
    let add = json!({ "kind": "pr-review", "builtin": "pr-review" });
    let added = call(port, owner, "POST", "/api/inbox/actions", add).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.body["handler"]["mode"], "practice");
    let destination = || async move {
        let listed = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        listed.body["handlers"][0]["destination"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let shown = destination().await;
    assert!(shown.contains("Teams (reply), as "), "{shown}");
    assert!(
        shown.contains(&format!("{WIDGETS} (review, approve), as alice")),
        "{shown}"
    );

    let file = std::fs::read(Handlers::path(&profile)).unwrap();
    let missing = call(port, owner, "PUT", path, json!({ "mode": "live" })).await;
    assert_eq!(missing.status, 400, "{}", missing.body);
    assert_eq!(missing.body["field"], "destination", "{}", missing.body);
    assert_eq!(missing.body["destination"], shown.as_str());
    let error = missing.body["error"].as_str().unwrap();
    assert!(error.contains("confirm where its real posts go"), "{error}");
    let blank = json!({ "mode": "live", "destination": "  " });
    let blank = call(port, owner, "PUT", path, blank).await;
    assert_eq!(blank.status, 400, "{}", blank.body);
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), file);

    // While it practices, the owner turns its review off: what they were shown is stale.
    let practicing = json!({ "actions": { "reply": "auto", "review": "off", "approve": "ask" } });
    let changed = call(port, owner, "PUT", path, practicing).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(changed.body["handler"]["mode"], "practice");
    let current = destination().await;
    assert_ne!(current, shown);
    assert!(
        current.contains(&format!("{WIDGETS} (approve), as alice")),
        "{current}"
    );
    let file = std::fs::read(Handlers::path(&profile)).unwrap();
    let stale = json!({ "mode": "live", "destination": shown });
    let stale = call(port, owner, "PUT", path, stale).await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert_eq!(stale.body["field"], "destination", "{}", stale.body);
    assert_eq!(stale.body["destination"], current.as_str());
    let error = stale.body["error"].as_str().unwrap();
    assert!(error.contains("changed since you were shown it"), "{error}");
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), file);

    let confirmed = json!({ "mode": "live", "destination": current });
    let live = call(port, owner, "PUT", path, confirmed).await;
    assert_eq!(live.status, 200, "{}", live.body);
    assert_eq!(live.body["handler"]["mode"], "live");
    let handlers = Handlers::load(&profile).unwrap();
    assert_eq!(handlers.get("pr-review").unwrap().mode, Mode::Live);
    let live_change = json!({ "settings": { "max_reviews_per_day": 2 } });
    let changed = call(port, owner, "PUT", path, live_change).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let back = call(port, owner, "PUT", path, json!({ "mode": "practice" })).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(back.body["handler"]["mode"], "practice");
    agent.shutdown().await;
}

/// The assigned-work handler's settings API (#2193) answers only the owner's own session, as the
/// Inbox's does: without a token, or with the token of agents connected over MCP or A2A, each
/// route is refused and changes nothing; on a digital worker's agent each is forbidden. GET
/// answers its settings, as they come until the owner changes them, and the plans it follows
/// through, not other handlers' follows, each with its plan's pull request and its times in
/// milliseconds. PUT replaces them whole, keeping a repository named by its URL as the Inbox
/// names it and its members once, without their @, and answers them as GET does: what each run
/// then reads, with a warning for each member no peer or squad matches, saved all the same. A
/// repository that isn't connected, a member or a name that isn't one, a value of
/// the wrong shape and a field it doesn't take are refused (400, naming the field) and change
/// nothing. Settings that aren't valid are answered with why, and PUT can replace them.
#[tokio::test]
async fn the_assigned_work_api_shows_and_replaces_its_settings_for_the_owner_alone() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let connected = call(port, owner, "POST", "/api/connect", Value::Null).await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    let integration = connected.body["token"].as_str().unwrap().to_owned();
    let route = "/api/inbox/assigned-work";
    let url = format!("https://{WIDGETS}");
    let change = json!({
        "work_repositories_only": true,
        "me": { "GitHub.com": ["alice-gh", "Alice-GH"] },
        "members": { url: ["@devbox1", "#work", "devbox1"] },
    });
    let path = assigned_work::Settings::path(&profile);
    for token in [None, Some(integration.as_str())] {
        for (method, body) in [("GET", Value::Null), ("PUT", change.clone())] {
            let denied = call(port, token, method, route, body).await;
            assert_eq!(denied.status, 401, "{method}: {}", denied.body);
        }
    }
    assert!(!path.exists());

    let shown = call(port, owner, "GET", route, Value::Null).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let none = json!({ "work_repositories_only": false, "me": {}, "members": {} });
    let expected = json!({
        "settings": none,
        "error": null,
        "handler": false,
        "handler_error": null,
        "unknown_members": [],
        "members_error": null,
        "follows": [],
    });
    assert_eq!(shown.body, expected);

    let set = call(port, owner, "PUT", route, change).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let saved = json!({
        "work_repositories_only": true,
        "me": { "github.com": ["alice-gh"] },
        "members": { WIDGETS: ["devbox1", "#work"] },
    });
    assert_eq!(set.body["settings"], saved);
    // Saved all the same, each member no peer on the allowlist or squad matches is warned of.
    let unknown: Vec<(&Value, &Value)> = set.body["unknown_members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (&m["repo"], &m["member"]))
        .collect();
    let (repo, devbox, work) = (json!(WIDGETS), json!("devbox1"), json!("#work"));
    assert_eq!(unknown, [(&repo, &devbox), (&repo, &work)], "{}", set.body);
    let loaded = assigned_work::Settings::load(&profile).unwrap();
    assert_eq!(serde_json::to_value(loaded).unwrap(), saved);

    let kept = std::fs::read(&path).unwrap();
    for (body, field) in [
        (
            json!({ "members": { "github.com/contoso-labs/site": ["devbox1"] } }),
            "members",
        ),
        (json!({ "members": { WIDGETS: ["dev box"] } }), "members"),
        (json!({ "me": { "github.com": ["alice smith"] } }), "me"),
        (json!({ "me": ["alice-gh"] }), "me"),
        (
            json!({ "members": { WIDGETS: 5 } }),
            "members.github.com/contoso-labs/widgets",
        ),
        (
            json!({ "work_repositories_only": "yes" }),
            "work_repositories_only",
        ),
        (json!({ "colour": "blue" }), "settings.colour"),
    ] {
        let refused = call(port, owner, "PUT", route, body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(std::fs::read(&path).unwrap(), kept);

    // The plans it follows through, not another handler's follows.
    let now = proofkin::runs::unix_now();
    let follow = |id: &str, handler: &str, thing: Value, through: Value| -> Followed {
        serde_json::from_value(json!({
            "id": id, "handler": handler, "request": seeded.waiting, "thing": thing,
            "until": "pull-request-merged", "every_mins": 30, "max_runs": 10,
            "started": now, "deadline": now + 168 * HOUR, "status": "following",
            "through": through,
        }))
        .unwrap()
    };
    let plan = json!({ "repo": WIDGETS, "plan": 7, "run": "run-7", "pull": 12 });
    let issue = json!({ "kind": "issue", "repo": WIDGETS, "number": 5 });
    let pull = json!({ "kind": "pull-request", "repo": WIDGETS, "number": 9 });
    Follows::update(&profile, |follows| {
        follows
            .follows
            .push(follow("0a1b2c3d", "work-item", issue, plan.clone()));
        follows
            .follows
            .push(follow("1b2c3d4e", "review", pull, Value::Null));
        Ok(())
    })
    .unwrap();
    let shown = call(port, owner, "GET", route, Value::Null).await;
    let follows = shown.body["follows"].as_array().unwrap();
    assert_eq!(follows.len(), 1, "{}", shown.body);
    let through = format!("issue {WIDGETS}#5 and its pull request {WIDGETS}#12");
    assert_eq!(
        (
            &follows[0]["id"],
            &follows[0]["what"],
            &follows[0]["through"]
        ),
        (&json!("0a1b2c3d"), &json!(through), &plan)
    );
    assert_eq!(follows[0]["deadline_ms"], (now + 168 * HOUR) * 1000);

    // Settings that aren't valid are answered with why; PUT replaces them whole.
    let wrong = format!(r#"{{ "members": {{ "{WIDGETS}": ["dev box"] }} }}"#);
    std::fs::write(&path, wrong).unwrap();
    let shown = call(port, owner, "GET", route, Value::Null).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(shown.body["settings"], Value::Null);
    let why = shown.body["error"].as_str().unwrap();
    assert!(why.contains("\"dev box\" isn't a member"), "{why}");
    let whole = json!({ "members": { WIDGETS: ["#any"] } });
    let fixed = call(port, owner, "PUT", route, whole).await;
    assert_eq!(fixed.status, 200, "{}", fixed.body);
    let members = &fixed.body["settings"]["members"];
    assert_eq!(members, &json!({ WIDGETS: ["#any"] }));
    assert_eq!(fixed.body["unknown_members"], json!([]), "{}", fixed.body);
    agent.shutdown().await;

    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    let (worker, port, token) = web_ui(home.path(), &helper).await;
    for (method, body) in [("GET", Value::Null), ("PUT", json!({ "me": {} }))] {
        let refused = call(port, Some(&token), method, route, body).await;
        assert_eq!(refused.status, 403, "{method}: {}", refused.body);
        let error = refused.body["error"].as_str().unwrap();
        assert!(error.contains("is a digital worker of 'alice'"), "{error}");
    }
    worker.shutdown().await;
}

/// The run seeded for the answers' test: a review handler's run on `request`, at `now`, with a
/// practice draft of a comment on an issue, a reply in the Teams thread waiting for the owner's
/// sign-off, and a review of the pull request waiting for it too.
fn proposed(request: &str, now: u64) -> Run {
    let label = "Alice Smith's stand-in (AI)";
    let issue = format!("issue {WIDGETS}#3");
    let pull = format!("pull request {WIDGETS}#12");
    let waiting = |action: &str, target: &str, repo: Option<&str>, at: Value, text: &str| {
        let (status, policy) = if action == "comment" {
            ("practice", "practice")
        } else {
            ("asking", "ask")
        };
        json!({
            "action": action, "target": target, "repo": repo, "policy": policy, "text": text,
            "acted": {
                "status": status, "policy": policy, "at": now,
                "change": { "action": action, "target": target, "repo": repo, "at": at, "text": text },
            },
        })
    };
    serde_json::from_value(json!({
        "id": "0c1d2e3f", "handler": "review", "request": request, "revision": 1,
        "triaged": now, "at": now, "outcome": "proposed",
        "proposals": [
            waiting(
                "comment", &issue, Some(WIDGETS),
                json!({ "repo": WIDGETS, "issue": 3, "label": label }),
                "The release notes need the new date.",
            ),
            waiting(
                "reply", "the Teams thread of item 1", None,
                json!({ "chat": "19:widgets@thread.v2", "message": "1700000000001", "label": label }),
                "I'll review it today.",
            ),
            waiting(
                "review", &pull, Some(WIDGETS),
                json!({ "repo": WIDGETS, "pull": 12, "head": "4f2a9c1", "label": label }),
                "Add a test for the retry.",
            ),
        ],
        "why": "Ada asks Alice to review pull request 12.",
        "model": "copilot/test-model", "model_calls": 1,
    }))
    .unwrap()
}

/// The owner answers her handlers' proposals through the web UI's API (#2188). She grades a
/// practice draft with small edits, then wrong with her note, which replaces that grade; a grade
/// that isn't good, small edits or wrong, small edits without the text as she edited it or with
/// the text as it was drafted, or a note with any grade but wrong is refused naming the field,
/// as is a grade of a change waiting for her sign-off (409), and none changes anything. She
/// edits the text of a change waiting for her sign-off, whose SHA-256 changes with it, so that
/// signing it off as she was shown it before is refused (409) and changes nothing, as is a
/// sign-off naming no SHA-256 (400), both saying it changed (`"reason": "changed"`, #2623), or
/// an edit of a title a reply doesn't have. Signed off as
/// she was shown it, while its handler is there and live, the change is tried once (here not posted, with no Work IQ sign-in) and
/// never again. She declines another, which then can't be signed off or declined again; a run
/// or a proposal that isn't there is refused (404).
#[tokio::test]
async fn the_owner_grades_practice_drafts_and_answers_sign_offs_through_the_inbox_api() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let now = proofkin::runs::unix_now();
    Runs::update(&profile, |runs| {
        runs.runs.push(proposed(&seeded.waiting, now));
        Ok(())
    })
    .unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    // Her review handler is there, live: a removed one's changes are never sent.
    let actions = json!({ "comment": "ask", "reply": "ask", "review": "ask" });
    let review = json!({ "kind": "review", "about": REVIEW_ABOUT, "actions": actions });
    let added = call(port, owner, "POST", "/api/inbox/actions", review).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.body["handler"]["mode"], "live", "{}", added.body);
    let proposal =
        |n: &str, answer: &str| format!("/api/inbox/runs/0c1d2e3f/proposals/{n}/{answer}");
    let kept = || std::fs::read(Runs::path(&profile)).unwrap();

    // A practice draft: graded with what each grade takes, or refused naming the field.
    let before = kept();
    for (n, body, status, field) in [
        ("1", json!({ "grade": "great" }), 400, "grade"),
        ("1", json!({}), 400, "grade"),
        ("1", json!({ "grade": "small-edits" }), 400, "text"),
        (
            "1",
            json!({ "grade": "small-edits", "text": "The release notes need the new date." }),
            400,
            "text",
        ),
        (
            "1",
            json!({ "grade": "good", "note": "Too long" }),
            400,
            "note",
        ),
        (
            "1",
            json!({ "grade": "good", "stars": 5 }),
            400,
            "grade.stars",
        ),
        ("2", json!({ "grade": "good" }), 409, ""),
        ("9", json!({ "grade": "good" }), 404, ""),
    ] {
        let refused = call(port, owner, "POST", &proposal(n, "grade"), body).await;
        assert_eq!(refused.status, status, "{}", refused.body);
        if !field.is_empty() {
            assert_eq!(refused.body["field"], field, "{}", refused.body);
        }
    }
    assert_eq!(kept(), before);
    let edited = "The release notes need the new date: 12 December.";
    let small = json!({ "grade": "small-edits", "text": edited });
    let graded = call(port, owner, "POST", &proposal("1", "grade"), small).await;
    assert_eq!(graded.status, 200, "{}", graded.body);
    let acted = &graded.body["run"]["proposals"][0]["acted"];
    assert_eq!(acted["status"], "practice", "{}", graded.body);
    assert_eq!(acted["graded"]["grade"], "small-edits");
    assert_eq!(acted["graded"]["text"], edited);
    let wrong = json!({ "grade": "wrong", "note": "Not this issue." });
    let regraded = call(port, owner, "POST", &proposal("1", "grade"), wrong).await;
    assert_eq!(regraded.status, 200, "{}", regraded.body);
    let grade = &regraded.body["proposal"]["acted"]["graded"];
    assert_eq!(grade["grade"], "wrong", "{}", regraded.body);
    assert_eq!(grade["note"], "Not this issue.");
    assert_eq!(grade["text"], Value::Null);

    // A change waiting for her sign-off: an edit changes its SHA-256, so the one she was shown
    // before signs nothing off.
    let listed = call(port, owner, "GET", "/api/inbox/runs", Value::Null).await;
    let shown = listed.body["runs"][0]["proposals"][1]["acted"]["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = kept();
    for (body, field) in [
        (json!({}), "text"),
        (json!({ "text": "  " }), "text"),
        (json!({ "title": "Review" }), "title"),
        (json!({ "to": "ada@contoso.com" }), "edit.to"),
    ] {
        let refused = call(port, owner, "POST", &proposal("2", "edit"), body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }
    assert_eq!(kept(), before);
    let text = json!({ "text": "I'll review it this afternoon." });
    let edited = call(port, owner, "POST", &proposal("2", "edit"), text).await;
    assert_eq!(edited.status, 200, "{}", edited.body);
    let change = &edited.body["proposal"]["acted"]["change"];
    assert_eq!(change["text"], "I'll review it this afternoon.");
    let digest = edited.body["run"]["proposals"][1]["acted"]["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(digest, shown);
    let before = kept();
    let stale = json!({ "digest": shown });
    let stale = call(port, owner, "POST", &proposal("2", "sign-off"), stale).await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let error = stale.body["error"].as_str().unwrap_or_default();
    assert!(error.contains("changed since you were shown it"), "{error}");
    assert_eq!(stale.body["reason"], "changed", "{}", stale.body);
    let unnamed = call(port, owner, "POST", &proposal("2", "sign-off"), json!({})).await;
    assert_eq!(
        (
            unnamed.status,
            &unnamed.body["field"],
            &unnamed.body["reason"]
        ),
        (400, &json!("digest"), &json!("changed"))
    );
    assert_eq!(kept(), before);

    // Signed off as she was shown it: tried once, and never again.
    let sign = json!({ "digest": digest });
    let signed = call(
        port,
        owner,
        "POST",
        &proposal("2", "sign-off"),
        sign.clone(),
    )
    .await;
    assert_eq!(signed.status, 200, "{}", signed.body);
    let acted = &signed.body["proposal"]["acted"];
    assert_eq!(acted["status"], "failed", "{}", signed.body);
    assert_eq!(acted["signed_off"]["digest"], digest);
    let ended = acted["ended"]["text"].as_str().unwrap_or_default();
    assert!(ended.contains("couldn't connect to Work IQ"), "{ended}");
    let shown = &signed.body["run"]["proposals"][1]["acted"]["status"];
    assert_eq!(shown, "failed");
    let again = call(port, owner, "POST", &proposal("2", "sign-off"), sign).await;
    assert_eq!(again.status, 409, "{}", again.body);

    // Declined: nothing of it is made, and it is answered once.
    let declined = call(port, owner, "POST", &proposal("3", "decline"), Value::Null).await;
    assert_eq!(declined.status, 200, "{}", declined.body);
    assert_eq!(declined.body["proposal"]["acted"]["status"], "declined");
    let review = json!({ "digest": declined.body["run"]["proposals"][2]["acted"]["digest"] });
    let late = call(port, owner, "POST", &proposal("3", "sign-off"), review).await;
    assert_eq!(late.status, 409, "{}", late.body);
    let twice = call(port, owner, "POST", &proposal("3", "decline"), Value::Null).await;
    assert_eq!(twice.status, 409, "{}", twice.body);

    let unknown = "/api/inbox/runs/ffffffff/proposals/1/decline";
    let missing = call(port, owner, "POST", unknown, Value::Null).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let first = proposal("first", "decline");
    let unnumbered = call(port, owner, "POST", &first, Value::Null).await;
    assert_eq!(
        (unnumbered.status, &unnumbered.body["field"]),
        (400, &json!("n"))
    );
    agent.shutdown().await;
}

/// #2623's standing approvals through the web UI's API: a card waiting for a sign-off says
/// whether one may be granted with it, a review in widgets offering "Approve and always allow
/// review in github.com/contoso-labs/widgets for 30 days" and a reply none (a new audience). A
/// sign-off with `always` of the reply is refused (409) before anything is signed off. A
/// standing approval granted lists with its scope and end, 30 days after it was granted;
/// revoked, it lists no more, and revoking it again is 404. Only the owner's session reaches
/// them.
#[tokio::test]
async fn standing_approvals_are_offered_listed_and_revoked_through_the_inbox_api() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let now = proofkin::runs::unix_now();
    Runs::update(&profile, |runs| {
        runs.runs.push(proposed(&seeded.waiting, now));
        Ok(())
    })
    .unwrap();
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let review = json!({ "kind": "review", "about": REVIEW_ABOUT, "actions": { "review": "ask" } });
    let added = call(port, owner, "POST", "/api/inbox/actions", review).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let route = "/api/inbox/standing-approvals";
    for (method, path) in [
        ("GET", route.to_owned()),
        ("DELETE", format!("{route}/0a1b2c3d")),
    ] {
        let denied = call(port, None, method, &path, Value::Null).await;
        assert_eq!(denied.status, 401, "{method} {path}: {}", denied.body);
    }

    // The cards say whether a standing approval may be granted with their sign-off.
    let listed = call(port, owner, "GET", "/api/inbox/runs", Value::Null).await;
    let proposals = &listed.body["runs"][0]["proposals"];
    let reply = &proposals[1]["acted"]["standing"];
    assert_eq!(
        (&reply["offer"], &reply["never"]),
        (&json!(false), &json!("new-audience"))
    );
    let offered = &proposals[2]["acted"]["standing"];
    let label = format!("Approve and always allow review in {WIDGETS} for 30 days");
    assert_eq!(
        (&offered["offer"], &offered["label"]),
        (&json!(true), &json!(label))
    );
    assert_eq!(proposals[0]["acted"]["standing"], Value::Null);

    // `always` on a reply is refused before anything is signed off.
    let kept = || std::fs::read(Runs::path(&profile)).unwrap();
    let before = kept();
    let digest = proposals[1]["acted"]["digest"].clone();
    let sign = |always: Value| json!({ "digest": digest, "always": always });
    let path = "/api/inbox/runs/0c1d2e3f/proposals/2/sign-off";
    let wrong = call(port, owner, "POST", path, sign(json!("yes"))).await;
    assert_eq!(
        (wrong.status, &wrong.body["field"]),
        (400, &json!("always"))
    );
    let refused = call(port, owner, "POST", path, sign(json!(true))).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    let error = refused.body["error"].as_str().unwrap_or_default();
    assert!(error.starts_with("no standing approval"), "{error}");
    assert_eq!(kept(), before);

    // Granted with the review's sign-off, it lists with its scope and end, until revoked.
    Runs::update(&profile, |runs| {
        let acted = runs.runs[0].proposals[2].acted.as_mut().unwrap();
        acted.status = Status::Failed;
        let digest = acted.change.as_ref().unwrap().digest();
        acted.signed_off = Some(SignedOff {
            digest,
            at: now,
            standing: None,
        });
        Ok(())
    })
    .unwrap();
    let granted = standing::grant(&profile, "0c1d2e3f", 3, now).unwrap();
    let answer = call(port, owner, "GET", route, Value::Null).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let listed = &answer.body["standing"];
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{}", answer.body);
    assert_eq!(
        (&listed[0]["id"], &listed[0]["action"], &listed[0]["repo"]),
        (&json!(granted.id), &json!("review"), &json!(WIDGETS))
    );
    let lasts =
        listed[0]["expires_ms"].as_u64().unwrap() - listed[0]["granted_ms"].as_u64().unwrap();
    assert_eq!(lasts, 30 * 24 * HOUR * 1000);
    let one = format!("{route}/{}", granted.id);
    let revoked = call(port, owner, "DELETE", &one, Value::Null).await;
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(revoked.body["revoked"]["id"], json!(granted.id));
    assert_eq!(revoked.body["standing"], json!([]));
    let again = call(port, owner, "DELETE", &one, Value::Null).await;
    assert_eq!(again.status, 404, "{}", again.body);
    agent.shutdown().await;
}

/// #2622: the settings history answers only the owner's session. A handler's policies changed
/// in the web UI are listed newest first, by "you" from "web UI", with the policies before and
/// after; only the last change can be restored, and the others say why not. Restoring one
/// whose policies were changed again since is refused (409) and changes nothing; restoring the
/// last sets the earlier policies back and is listed as a change of its own; a change the
/// history doesn't have is 404.
#[tokio::test]
async fn the_settings_history_lists_a_handlers_changes_and_restores_only_the_last() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let _seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());
    let history = "/api/settings/history?setting=handler.review.policies";
    let restore = "/api/settings/history/restore";
    for (method, path) in [("GET", history), ("POST", restore)] {
        let body = json!({ "setting": "handler.review.policies", "change": 1 });
        let denied = call(port, None, method, path, body).await;
        assert_eq!(denied.status, 401, "{method} {path}: {}", denied.body);
    }
    let review = json!({
        "kind": "review",
        "about": "Someone asks Alice to review a pull request",
        "actions": { "review": "practice" },
    });
    let added = call(port, owner, "POST", "/api/inbox/actions", review).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let practice = added.body["handler"]["actions"].clone();
    let asking = json!({ "actions": { "review": "ask" } });
    let set = call(port, owner, "PUT", "/api/inbox/actions/review", asking).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let asks = set.body["handler"]["actions"].clone();

    let listed = call(port, owner, "GET", history, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["keep"], 20);
    let setting = &listed.body["settings"][0];
    assert_eq!(setting["setting"], "handler.review.policies");
    let changes = setting["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{}", listed.body);
    let (last, first) = (&changes[0], &changes[1]);
    assert_eq!(
        (&last["by_shown"], &last["via_shown"]),
        (&json!("you"), &json!("web UI"))
    );
    assert_eq!(
        (&last["before"]["actions"], &last["after"]["actions"]),
        (&practice, &asks)
    );
    assert_eq!(first["before"], Value::Null);
    assert_eq!(
        (&last["restorable"], &first["restorable"]),
        (&json!(true), &json!(false))
    );
    assert!(
        first["why_not"]
            .as_str()
            .unwrap()
            .contains("changed again since")
    );

    let kept = std::fs::read(Handlers::path(&profile)).unwrap();
    let older = json!({ "setting": "handler.review.policies", "change": first["id"] });
    let refused = call(port, owner, "POST", restore, older).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.body["error"],
        "it was changed again since, by you (web UI): restore that change first"
    );
    assert_eq!(std::fs::read(Handlers::path(&profile)).unwrap(), kept);
    let gone = json!({ "setting": "handler.review.policies", "change": 99 });
    let missing = call(port, owner, "POST", restore, gone).await;
    assert_eq!(missing.status, 404, "{}", missing.body);

    let back = json!({ "setting": "handler.review.policies", "change": last["id"] });
    let restored = call(port, owner, "POST", restore, back).await;
    assert_eq!(restored.status, 200, "{}", restored.body);
    let changes = restored.body["settings"][0]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0]["restores"], last["id"]);
    assert_eq!(changes[0]["after"]["actions"], practice);
    let handlers = call(port, owner, "GET", "/api/inbox/actions", Value::Null).await;
    assert_eq!(handlers.body["handlers"][0]["actions"], practice);

    // A change that removed the handler still holds, but is listed as not restorable, saying
    // why, and its restore is refused: the handler is added again instead.
    let removed = call(
        port,
        owner,
        "DELETE",
        "/api/inbox/actions/review",
        Value::Null,
    )
    .await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let listed = call(port, owner, "GET", history, Value::Null).await;
    let removal = &listed.body["settings"][0]["changes"][0];
    assert_eq!(removal["after"], Value::Null, "{}", listed.body);
    assert_eq!(removal["restorable"], false);
    assert_eq!(
        removal["why_not"],
        "that change removed the handler \"review\": add it again instead"
    );
    let again = json!({ "setting": "handler.review.policies", "change": removal["id"] });
    let refused = call(port, owner, "POST", restore, again).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(refused.body["error"], removal["why_not"]);
    agent.shutdown().await;
}
