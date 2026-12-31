//! `proofkin factory` end to end: the binary, against a profiles home of its own whose
//! profile alice is signed in to Codex only. Nothing here calls a model: the draft
//! module's tests cover drafting with one.

#[path = "common/factory.rs"]
mod factory_fixture;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use proofkin::factory::FactoryStore;
use proofkin::factory::blueprint::from_value;
use proofkin::factory::store::{DeploymentRecord, FolderHow, now};
use proofkin::mcp::McpServer;
use proofkin::shares::{Share, ShareStore};
use proofkin::skills::Skills;
use proofkin::workers::{follow, take_off, worker_of};
use proofkin::{Access, Agent, AgentConfig, Network, Profile, SecretKey};
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

/// A test editor: `fail` exits non-zero, `garble` saves text that isn't JSON, `fix`
/// drops the skills and retitles the blueprint.
const EDITOR: &str = r#"import json, sys
mode, path = sys.argv[1], sys.argv[2]
if mode == "fail":
    sys.exit(3)
if mode == "garble":
    with open(path, "w", encoding="utf-8") as f:
        f.write("not json")
    sys.exit(0)
with open(path, encoding="utf-8") as f:
    blueprint = json.load(f)
blueprint.pop("skills", None)
blueprint["title"] = "Edited in an editor"
with open(path, "w", encoding="utf-8") as f:
    json.dump(blueprint, f)
"#;

struct Home(tempfile::TempDir);

/// The fake npm's launcher in its folder (see [`Home::fake_npm`]).
const NPM_LAUNCHER: &str = if cfg!(windows) { "npm.cmd" } else { "npm" };

/// What a command did: whether it succeeded, and what it printed (stdout, then stderr).
struct Ran {
    ok: bool,
    out: String,
}

impl Home {
    /// A profiles home where alice is signed in to Codex.
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        home.profile("alice", r#"{"codex": {"source": "login"}}"#);
        home
    }

    fn profile(&self, name: &str, config: &str) {
        let dir = self.path().join("profiles").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("profile.json"), config).unwrap();
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// `proofkin` in this home.
    fn base(&self) -> Command {
        let mut command = Command::new(EXE);
        command
            .env("PROOFKIN_HOME", self.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .env("PROOFKIN_NPM", self.npm_dir().join(NPM_LAUNCHER))
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .stdin(Stdio::null());
        command
    }

    fn npm_dir(&self) -> std::path::PathBuf {
        self.path().join("fake-npm")
    }

    /// Makes the fake npm (tests/fixtures/fake_npm.cjs) this home's `proofkin` installs the
    /// Dev Box MCP server with, beside the fake server it installs: its folder, where it keeps
    /// its runs (calls.jsonl) and that server's starts (starts.jsonl).
    fn fake_npm(&self) -> std::path::PathBuf {
        let dir = self.npm_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures");
        for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
            std::fs::copy(fixtures.join(file), dir.join(file)).unwrap();
        }
        let script = dir.join("fake_npm.cjs");
        let launcher = if cfg!(windows) {
            format!("@echo off\r\nnode \"{}\" %*\r\n", script.display())
        } else {
            format!("#!/bin/sh\nexec node '{}' \"$@\"\n", script.display())
        };
        std::fs::write(dir.join(NPM_LAUNCHER), launcher).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(dir.join(NPM_LAUNCHER), mode).unwrap();
        }
        dir
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.base();
        command.arg("factory").args(args);
        command
    }

    /// Another proofkin command (not `factory`), and what it did.
    fn proofkin(&self, args: &[&str]) -> Ran {
        ran(self.base().args(args).output().unwrap())
    }

    fn proofkin_ok(&self, args: &[&str]) -> String {
        let ran = self.proofkin(args);
        assert!(ran.ok, "proofkin {} failed:\n{}", args.join(" "), ran.out);
        ran.out
    }

    fn run(&self, args: &[&str]) -> Ran {
        ran(self.command(args).output().unwrap())
    }

    fn run_with_stdin(&self, args: &[&str], input: &str) -> Ran {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        ran(child.wait_with_output().unwrap())
    }

    fn ok(&self, args: &[&str]) -> String {
        let ran = self.run(args);
        assert!(ran.ok, "factory {} failed:\n{}", args.join(" "), ran.out);
        ran.out
    }

    fn fails(&self, args: &[&str]) -> String {
        let ran = self.run(args);
        assert!(
            !ran.ok,
            "factory {} should fail:\n{}",
            args.join(" "),
            ran.out
        );
        ran.out
    }

    /// Draft `name`'s blueprint, as `show --json` prints it.
    fn blueprint(&self, name: &str) -> Value {
        serde_json::from_str(&self.ok(&["show", name, "--json", "--profile", "alice"])).unwrap()
    }
}

fn ran(output: Output) -> Ran {
    Ran {
        ok: output.status.success(),
        out: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

/// The file a refused edit was kept in, as the message names it; removed once read.
fn kept_edit(out: &str) -> String {
    let (_, rest) = out.split_once("your edit is in ").expect(out);
    let path = rest.split(')').next().unwrap();
    let text = std::fs::read_to_string(path).expect(path);
    std::fs::remove_file(path).unwrap();
    text
}

#[test]
fn a_template_starts_a_draft_that_is_listed_shown_checked_and_deleted() {
    let home = Home::new();
    let templates = home.ok(&["templates"]);
    for name in ["code-reviewer", "implementer", "financial-analyst"] {
        assert!(templates.contains(name), "{templates}");
    }
    assert!(
        home.ok(&["list", "--profile", "alice"])
            .contains("no agents yet")
    );

    let out = home.fails(&["new", "rev", "--profile", "alice"]);
    assert!(out.contains("give --template NAME"), "{out}");
    let out = home.fails(&["new", "rev", "--template", "nope", "--profile", "alice"]);
    assert!(out.contains("there is no template 'nope'"), "{out}");

    let out = home.ok(&[
        "new",
        "rev",
        "--template",
        "code-reviewer",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("created draft rev (drafted from template code-reviewer): no problems"),
        "{out}"
    );
    let blueprint = home.blueprint("rev");
    assert_eq!(blueprint["name"], "rev");
    assert_eq!(
        blueprint["model"]["providers"],
        json!(["codex"]),
        "only what alice is signed in to"
    );

    let shown = home.ok(&["show", "rev", "--profile", "alice"]);
    for part in [
        "rev (draft): Code reviewer",
        "asks for: read-only access; skills code-review, security-review",
        "runs on: codex",
        "written: from a template (template code-reviewer)",
        "alice  drafted from template code-reviewer",
        "problems: no problems",
    ] {
        assert!(shown.contains(part), "{part:?} isn't in:\n{shown}");
    }
    let listed = home.ok(&["list", "--profile", "alice"]);
    assert!(
        listed.contains("rev") && listed.contains("Code reviewer"),
        "{listed}"
    );
    assert!(
        home.ok(&["check", "rev", "--profile", "alice"])
            .contains("rev: no problems")
    );

    let out = home.fails(&[
        "new",
        "rev",
        "--template",
        "researcher",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("'rev' is already another agent or draft"),
        "{out}"
    );
    let out = home.fails(&[
        "new",
        "me",
        "--template",
        "researcher",
        "--profile",
        "alice",
    ]);
    assert!(out.contains("'me' is already a reserved name"), "{out}");

    assert!(
        home.ok(&["delete", "rev", "--profile", "alice"])
            .contains("deleted rev")
    );
    assert!(
        home.ok(&["list", "--profile", "alice"])
            .contains("no agents yet")
    );
    let out = home.fails(&["delete", "rev", "--profile", "alice"]);
    assert!(out.contains("the factory has no agent 'rev'"), "{out}");
    let out = home.fails(&["show", "rev", "--profile", "alice"]);
    assert!(out.contains("the factory has no draft 'rev'"), "{out}");
}

/// The researcher and implementer templates come with the files their cases work on: a draft
/// from one has them in its fixtures folder, so its suite has what it names; `templates` says
/// what the implementer's evaluation needs that a draft can't bring.
#[test]
fn a_draft_from_a_template_has_the_files_its_cases_work_on() {
    let home = Home::new();
    let templates = home.ok(&["templates"]);
    let implementer = templates
        .lines()
        .find(|line| line.trim_start().starts_with("implementer "))
        .expect(&templates);
    assert!(
        implementer.ends_with("; needs a deploy folder whose test check runs node --test"),
        "{implementer}"
    );

    let out = home.ok(&[
        "new",
        "ask",
        "--template",
        "researcher",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("(drafted from template researcher, 3 fixtures): no problems"),
        "{out}"
    );
    let fixtures = home
        .path()
        .join("profiles/alice/factory/agents/ask/fixtures");
    for file in ["README.md", "src/main.py", "config.ini"] {
        assert!(fixtures.join(file).is_file(), "{file}");
    }
    let main = std::fs::read_to_string(fixtures.join("src/main.py")).unwrap();
    assert!(main.contains("https://api.example.test/rates"), "{main}");
}

/// The stand-in template is listed, read-only with its cases, and a draft from it brings the
/// knowledge its cases answer from and passes `check` unchanged.
#[test]
fn the_stand_in_template_is_listed_and_a_draft_from_it_passes_check() {
    let home = Home::new();
    let templates = home.ok(&["templates"]);
    let standin = templates
        .lines()
        .find(|line| line.trim_start().starts_with("stand-in "))
        .expect(&templates);
    let purpose = "Answers questions people ask its owner";
    for part in ["read-only", " 18  ", purpose] {
        assert!(standin.contains(part), "{part:?} isn't in: {standin}");
    }

    let out = home.ok(&[
        "new",
        "standin",
        "--template",
        "stand-in",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("(drafted from template stand-in, 1 fixture): no problems"),
        "{out}"
    );
    let knowledge = home
        .path()
        .join("profiles/alice/factory/agents/standin/fixtures/knowledge.md");
    let knowledge = std::fs::read_to_string(knowledge).unwrap();
    assert!(knowledge.contains("Note for the stand-in"), "{knowledge}");
    let out = home.ok(&["check", "standin", "--profile", "alice"]);
    assert!(out.contains("standin: no problems"), "{out}");
}

#[test]
fn edits_are_checked_when_saved_and_kept_with_their_problems() {
    let home = Home::new();
    home.ok(&[
        "new",
        "scout",
        "--template",
        "researcher",
        "--profile",
        "alice",
    ]);

    let mut blueprint = home.blueprint("scout");
    blueprint["skills"] = json!(["no-such-skill"]);
    let file = home.path().join("scout.json");
    std::fs::write(&file, blueprint.to_string()).unwrap();
    let file = file.to_str().unwrap();
    let out = home.ok(&["edit", "scout", "--from", file, "--profile", "alice"]);
    assert!(out.contains("saved draft scout: 1 error"), "{out}");
    assert!(
        out.contains("no-such-skill") && out.contains("fix:"),
        "{out}"
    );
    let out = home.fails(&["check", "scout", "--profile", "alice"]);
    assert!(out.contains("scout has 1 error"), "{out}");
    assert!(home.ok(&["list", "--profile", "alice"]).contains("1 error"));

    // What isn't this agent's blueprint isn't saved.
    let edit = ["edit", "scout", "--from", "-", "--profile", "alice"];
    let out = home.run_with_stdin(&edit, "{ not json");
    assert!(
        !out.ok && out.out.contains("not saved: this isn't JSON"),
        "{}",
        out.out
    );
    let mut renamed = blueprint.clone();
    renamed["name"] = json!("other");
    let out = home.run_with_stdin(&edit, &renamed.to_string());
    assert!(
        !out.ok && out.out.contains("the blueprint's name must stay \"scout\""),
        "{}",
        out.out
    );
    assert_eq!(home.blueprint("scout"), blueprint);

    // In an editor: one that fails changes nothing, text that isn't JSON is kept for
    // the owner, and what it saves is checked.
    let script = home.path().join("editor.py");
    std::fs::write(&script, EDITOR).unwrap();
    let in_editor = |mode: &str| {
        let mut command = home.command(&["edit", "scout", "--profile", "alice"]);
        command.env(
            "VISUAL",
            format!("{} \"{}\" {mode}", python(), script.display()),
        );
        ran(command.output().unwrap())
    };
    let out = in_editor("fail");
    assert!(
        !out.ok && out.out.contains("the draft wasn't changed"),
        "{}",
        out.out
    );
    assert!(kept_edit(&out.out).contains("no-such-skill"));
    let out = in_editor("garble");
    assert!(!out.ok && out.out.contains("not saved"), "{}", out.out);
    assert_eq!(kept_edit(&out.out), "not json");
    assert_eq!(home.blueprint("scout"), blueprint);

    let out = in_editor("fix");
    assert!(
        out.ok && out.out.contains("saved draft scout: no problems"),
        "{}",
        out.out
    );
    let fixed = home.blueprint("scout");
    assert_eq!(fixed["title"], "Edited in an editor");
    assert!(fixed.get("skills").is_none(), "{fixed}");
    home.ok(&["check", "scout", "--profile", "alice"]);
    let shown = home.ok(&["show", "scout", "--profile", "alice"]);
    assert_eq!(shown.matches("alice  edited").count(), 2, "{shown}");
}

#[test]
fn a_blueprint_file_is_checked_with_the_fixtures_next_to_it() {
    let home = Home::new();
    let dir = home.path().join("analyst");
    std::fs::create_dir_all(&dir).unwrap();
    let mut blueprint = proofkin::factory::templates::get("data-analyst").unwrap();
    blueprint["name"] = json!("analyst");
    blueprint["model"]["providers"] = json!(["codex"]);
    blueprint["evals"]["cases"][0]["fixtures"] = json!(["sales.csv"]);
    let path = dir.join("blueprint.json");
    std::fs::write(&path, blueprint.to_string()).unwrap();
    let file = path.to_str().unwrap();
    let check = ["check", "--file", file, "--profile", "alice"];

    let out = home.fails(&check);
    assert!(
        out.contains("fixture sales.csv isn't in the fixtures folder"),
        "{out}"
    );
    std::fs::create_dir_all(dir.join("fixtures")).unwrap();
    std::fs::write(
        dir.join("fixtures").join("sales.csv"),
        "quarter,revenue\nQ1,10\n",
    )
    .unwrap();
    assert!(home.ok(&check).contains("no problems"));

    blueprint["model"]["providers"] = json!(["codex", "claude"]);
    std::fs::write(&path, blueprint.to_string()).unwrap();
    let out = home.fails(&check);
    assert!(
        out.contains("the profile isn't signed in to claude")
            && out.contains("proofkin auth login claude --profile alice"),
        "{out}"
    );

    std::fs::write(&path, r#"{"schema": "proofkin.agent-blueprint/v9"}"#).unwrap();
    let out = home.fails(&check);
    assert!(out.contains("has 1 error"), "{out}");
}

#[test]
fn drafting_needs_a_provider_the_profile_is_signed_in_to() {
    let home = Home::new();
    home.profile("bob", "{}");

    let describe = "Summarize the quarterly reports";
    let out = home.fails(&["new", "x", "--describe", describe, "--profile", "bob"]);
    assert!(
        out.contains("isn't signed in to a provider")
            && out.contains("proofkin auth login copilot --profile bob"),
        "{out}"
    );
    let out = home.fails(&["new", "x", "--template", "researcher", "--profile", "bob"]);
    assert!(out.contains("proofkin auth login"), "{out}");
    let out = home.fails(&[
        "new",
        "x",
        "--describe",
        describe,
        "--using",
        "claude",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("isn't signed in to claude: proofkin auth login claude --profile alice"),
        "{out}"
    );
    let out = home.fails(&["new", "alice", "--describe", describe, "--profile", "alice"]);
    assert!(out.contains("'alice' is already a profile"), "{out}");
    assert!(
        home.ok(&["list", "--profile", "alice"])
            .contains("no agents yet")
    );
    assert!(
        home.ok(&["list", "--profile", "bob"])
            .contains("no agents yet")
    );
}
#[test]
fn a_draft_is_built_into_the_same_files_each_time_and_kept_by_their_hash() {
    let home = Home::new();
    home.ok(&[
        "new",
        "rev",
        "--template",
        "code-reviewer",
        "--profile",
        "alice",
    ]);
    let out = home.ok(&["build", "rev", "--profile", "alice"]);
    for file in [
        "agent.md",
        "blueprint.json",
        "evals.json",
        "skills/rev.code-review.md",
        "skills/rev.security-review.md",
    ] {
        assert!(
            out.contains(&format!("  {file} (")),
            "{file} isn't in:\n{out}"
        );
    }
    let field = |out: &str, name: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(name))
            .unwrap_or_else(|| panic!("no {name:?} in:\n{out}"))
            .to_owned()
    };
    let hash = field(&out, "hash: ");
    assert!(hash.len() == 64 && out.contains(&format!("built rev: {}", &hash[..12])));
    let dir = std::path::PathBuf::from(field(&out, "in: "));
    let agent = std::fs::read_to_string(dir.join("agent.md")).unwrap();
    let front = agent.split("---").nth(1).unwrap();
    assert!(
        front.contains("name: rev")
            && front.contains("skills: [rev.code-review, rev.security-review]"),
        "{agent}"
    );
    assert!(
        !front.contains("tools:") && !front.contains("model:"),
        "{agent}"
    );
    assert!(agent.contains("OUT_OF_SCOPE"), "{agent}");

    // The same draft builds the same bytes again, kept once.
    let again = home.ok(&["build", "rev", "--profile", "alice"]);
    assert_eq!(field(&again, "hash: "), hash);
    let shown = home.ok(&["show", "rev", "--profile", "alice"]);
    assert!(
        shown.contains(&format!("builds: {}", &hash[..12])),
        "{shown}"
    );
    // It is evaluated on what the profile runs: alice's Codex, at its default model.
    assert!(
        shown.contains("evaluated on: codex (its default model)"),
        "{shown}"
    );

    // A build changed after it was made is refused, not used.
    std::fs::write(
        dir.join("agent.md"),
        agent.replace("OUT_OF_SCOPE", "anything goes"),
    )
    .unwrap();
    let out = home.fails(&["build", "rev", "--profile", "alice"]);
    assert!(out.contains("doesn't match its hash"), "{out}");

    // A draft with an error isn't built.
    let mut blueprint = home.blueprint("rev");
    blueprint["skills"] = json!(["no-such-skill"]);
    let edit = ["edit", "rev", "--from", "-", "--profile", "alice"];
    assert!(home.run_with_stdin(&edit, &blueprint.to_string()).ok);
    let out = home.fails(&["build", "rev", "--profile", "alice"]);
    assert!(
        out.contains("rev isn't built: its draft has errors"),
        "{out}"
    );
}

#[test]
fn share_commands_save_list_and_clear_folder_task_limits() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&[
        "share",
        "add",
        "app",
        path,
        "--profile",
        "alice",
        "--tasks",
        "1",
    ]);
    let list = || home.proofkin_ok(&["share", "list", "--profile", "alice"]);
    assert!(list().contains("editing tasks at once: 1"));
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let saved = || {
        let json: Value =
            serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
        json["shares"][0]["task_limit"].clone()
    };
    assert_eq!(saved(), 1);

    // Sharing it again to change another setting doesn't silently remove its protection.
    home.proofkin_ok(&[
        "share",
        "add",
        "app",
        path,
        "--profile",
        "alice",
        "--access",
        "workspace-write",
    ]);
    let invalid = home.proofkin(&["share", "tasks", "app", "0", "--profile", "alice"]);
    assert!(!invalid.ok);
    assert!(invalid.out.contains("1 or more"));
    assert_eq!(saved(), 1);

    home.proofkin_ok(&["share", "tasks", "app", "5", "--profile", "alice"]);
    assert_eq!(saved(), 5);
    assert!(list().contains("editing tasks at once: 5"));
    home.proofkin_ok(&["share", "tasks", "app", "any", "--profile", "alice"]);
    assert!(saved().is_null());
    assert!(list().contains("editing tasks at once: any"));
}

#[test]
fn mcp_add_saves_argument_rules_and_mcp_list_and_import_show_them() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let add = |extra: &[&str]| {
        let mut args = vec!["mcp", "add", "app", "devbox"];
        args.extend(["--tool", "devbox_resource", "--tool", "devbox_action"]);
        args.extend(["--tool", "kusto_query"]);
        args.extend(extra);
        args.extend(["--profile", "alice", "--", "npx", "@microsoft/devbox-mcp"]);
        home.proofkin(&args)
    };
    let ran = add(&[
        "--allow-arg",
        "devbox_resource:operation=read",
        "--allow-arg",
        "devbox_action:action= start , stop",
        "--deny-arg-prefix",
        "kusto_query:query=.drop",
        "--deny-arg",
        "kusto_query: cluster",
    ]);
    assert!(ran.ok, "{}", ran.out);
    let rules = [
        "rule: --allow-arg devbox_resource:operation=read",
        "rule: --allow-arg devbox_action:action=start,stop",
        "rule: --deny-arg-prefix kusto_query:query=.drop",
        "rule: --deny-arg kusto_query:cluster",
    ];
    for rule in rules {
        assert!(ran.out.contains(rule), "{}", ran.out);
    }
    let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    for rule in rules {
        assert!(list.contains(rule), "{list}");
    }
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let saved: Value =
        serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
    assert_eq!(
        saved["shares"][0]["mcp"]["devbox"]["arg_rules"][1],
        json!({"rule": "allow", "tool": "devbox_action", "arg": "action",
               "values": ["start", "stop"]})
    );
    assert_eq!(
        saved["shares"][0]["mcp"]["devbox"]["arg_rules"][3],
        json!({"rule": "deny", "tool": "kusto_query", "arg": "cluster"})
    );

    // A rule on a tool the server doesn't offer, or one that can't be read, isn't saved.
    for (rule, error) in [
        (
            ["--allow-arg", "task_resource:operation=listTasks"],
            "add --tool task_resource",
        ),
        (["--allow-arg", "devbox_resource:operation"], "--allow-arg"),
        (
            ["--deny-arg-prefix", "kusto_query:query="],
            "--deny-arg-prefix",
        ),
        (["--deny-arg", "kusto_query:cluster=x"], "--deny-arg"),
        (
            ["--deny-arg", "task_resource:name"],
            "add --tool task_resource",
        ),
    ] {
        let ran = add(&rule);
        assert!(!ran.ok && ran.out.contains(error), "{rule:?}: {}", ran.out);
    }
    assert_eq!(
        home.proofkin_ok(&["mcp", "list", "--profile", "alice"]),
        list
    );

    // Importing keeps the rules proofkin can express and says which it left out.
    let file = home.path().join("mcp.json");
    let config = json!({ "mcpServers": { "kusto": {
        "command": "node",
        "args": ["kusto-server.js"],
        "tools": ["kusto_query"],
        "argRules": [
            {"rule": "deny_prefix", "tool": "kusto_query", "arg": "query", "prefix": ".set"},
            {"rule": "allow_regex", "tool": "kusto_query", "arg": "query", "pattern": "^T"},
            {"rule": "deny", "tool": "kusto_query", "arg": "subscription"},
        ],
    }}});
    std::fs::write(&file, config.to_string()).unwrap();
    let file = file.to_str().unwrap();
    let import = [
        "mcp",
        "import",
        file,
        "--share",
        "app",
        "--profile",
        "alice",
    ];
    let out = home.proofkin_ok(&import);
    assert!(out.contains("note: kusto: its argument rule"), "{out}");
    assert!(out.contains("allow_regex"), "{out}");
    assert!(
        out.contains("rule: --deny-arg-prefix kusto_query:query=.set"),
        "{out}"
    );
    assert!(
        out.contains("rule: --deny-arg kusto_query:subscription"),
        "{out}"
    );
}

#[test]
fn mcp_add_azure_data_explorer_adds_the_pinned_preset_and_mcp_list_names_it() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let saved = |name: &str| -> Value {
        let shares: Value =
            serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
        shares["shares"][0]["mcp"][name].clone()
    };
    let command = |version: &str| {
        json!([
            "-y",
            format!("@azure/mcp@{version}"),
            "server",
            "start",
            "--namespace",
            "kusto",
            "--mode",
            "all",
            "--read-only"
        ])
    };
    let all_tools = json!([
        "kusto_cluster_list",
        "kusto_cluster_get",
        "kusto_database_list",
        "kusto_table_list",
        "kusto_table_schema",
        "kusto_sample",
        "kusto_query"
    ]);

    // The defaults: the tested version, every Kusto tool, no management commands.
    let out = home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "adx",
        "--azure-data-explorer",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("rule: --deny-arg-prefix kusto_query:query=."),
        "{out}"
    );
    assert!(
        out.contains("@azure/mcp 4.0.0-beta.11, any cluster"),
        "{out}"
    );
    assert!(
        out.contains("Azure sign-in") && out.contains("proofkin doctor"),
        "{out}"
    );
    let adx = saved("adx");
    assert_eq!(adx["command"], "npx");
    assert_eq!(adx["args"], command("4.0.0-beta.11"));
    assert_eq!(adx["tools"], all_tools);
    assert_eq!(adx["access"], "read-only");
    assert_eq!(
        adx["preset"],
        json!({"name": "azure-data-explorer", "version": "4.0.0-beta.11"})
    );
    assert_eq!(
        adx["arg_rules"],
        json!([{"rule": "deny_prefix", "tool": "kusto_query", "arg": "query", "prefix": "."}])
    );

    // --version and --cluster-uri change the command and add the cluster's rules.
    let out = home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "help",
        "--azure-data-explorer",
        "--cluster-uri",
        "https://help.kusto.windows.net/",
        "--version",
        "4.1.0",
        "--tool",
        "kusto_query",
        "--tool",
        "kusto_table_list",
        "--profile",
        "alice",
    ]);
    let cluster = "cluster-uri=https://help.kusto.windows.net,https://help.kusto.windows.net/";
    for rule in [
        "rule: --deny-arg-prefix kusto_query:query=.".to_owned(),
        format!("rule: --allow-arg kusto_table_list:{cluster}"),
        format!("rule: --allow-arg kusto_query:{cluster}"),
        "rule: --deny-arg kusto_table_list:cluster".to_owned(),
        "rule: --deny-arg kusto_query:subscription".to_owned(),
    ] {
        assert!(out.contains(&rule), "{rule}: {out}");
    }
    let help = saved("help");
    assert_eq!(help["args"], command("4.1.0"));
    assert_eq!(help["tools"], json!(["kusto_query", "kusto_table_list"]));
    assert_eq!(
        help["preset"],
        json!({"name": "azure-data-explorer", "version": "4.1.0",
               "cluster_uri": "https://help.kusto.windows.net"})
    );
    assert_eq!(help["arg_rules"].as_array().unwrap().len(), 7);

    let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    for line in [
        "preset: Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, any cluster",
        "preset: Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.1.0, only the cluster https://help.kusto.windows.net",
        "rule: --deny-arg-prefix kusto_query:query=.",
    ] {
        assert!(list.contains(line), "{line}: {list}");
    }
    assert!(
        list.contains(&format!("rule: --allow-arg kusto_query:{cluster}")),
        "{list}"
    );

    // Options that don't fit the preset are refused, and nothing is saved.
    for (args, error) in [
        (
            vec!["--cluster-uri", "https://help.kusto.windows.net"],
            "--azure-data-explorer",
        ),
        (
            vec![
                "--azure-data-explorer",
                "--cluster-uri",
                "http://help.kusto.windows.net",
            ],
            "--cluster-uri must be a cluster's https:// address",
        ),
        (
            vec!["--azure-data-explorer", "--version", "latest --mode all"],
            "isn't a version of @azure/mcp",
        ),
        (
            vec!["--azure-data-explorer", "--tool", "kusto_table_drop"],
            "not 'kusto_table_drop'",
        ),
        (
            vec!["--azure-data-explorer", "--workiq"],
            "cannot be used with",
        ),
    ] {
        let mut all = vec!["mcp", "add", "app", "other"];
        all.extend(args.iter().copied());
        all.extend(["--profile", "alice"]);
        let ran = home.proofkin(&all);
        assert!(!ran.ok && ran.out.contains(error), "{args:?}: {}", ran.out);
    }
    let ran = home.proofkin(&[
        "mcp",
        "add",
        "app",
        "other",
        "--azure-data-explorer",
        "--profile",
        "alice",
        "--",
        "npx",
        "something-else",
    ]);
    assert!(
        !ran.ok && ran.out.contains("cannot be used with"),
        "{}",
        ran.out
    );
    assert!(saved("other").is_null());
    assert_eq!(
        home.proofkin_ok(&["mcp", "list", "--profile", "alice"]),
        list
    );
}

#[test]
fn mcp_add_and_list_say_when_a_folder_allows_less_access_than_a_server_needs() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    let share = |name: &str, access: &str| {
        let args = ["share", "add", name, path, "--access", access];
        home.proofkin_ok(&[&args[..], &["--profile", "alice"]].concat());
    };
    let add = |folder: &str, name: &str, access: &[&str]| {
        let args = ["mcp", "add", folder, name];
        let command = ["--profile", "alice", "--", "node", "server.js"];
        home.proofkin_ok(&[&args[..], access, &command].concat())
    };
    // What `mcp list` shows of one server: its line and those below it, up to the next one's.
    let listed = |label: &str| {
        let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
        let mut lines = list
            .lines()
            .skip_while(|line| line.split_whitespace().next() != Some(label));
        let first = lines.next().unwrap_or_else(|| panic!("no {label}: {list}"));
        let rest = lines.take_while(|line| line.starts_with("   "));
        std::iter::once(first)
            .chain(rest)
            .collect::<Vec<_>>()
            .join("\n")
    };
    share("desk", "workspace-write");
    share("docs", "read-only");
    share("lab", "full");

    // Offered all the same, at the default access, with why no task can use it.
    let desk = "warning: no task in desk can use it: the folder allows at most workspace-write; \
                offer it with --access workspace-write or less";
    let out = add("desk", "browser", &[]);
    assert!(out.contains("with at least full access"), "{out}");
    assert!(out.contains(desk), "{out}");
    let shown = listed("desk/browser");
    assert!(
        shown.contains("full+ access") && shown.contains(desk),
        "{shown}"
    );

    // Servers imported from a configuration file need full access by default too.
    let config = home.path().join("mcp.json");
    let servers = json!({"mcpServers": {"imported": {"command": "node", "args": ["server.js"]}}});
    std::fs::write(&config, servers.to_string()).unwrap();
    let import = |access: &[&str]| {
        let args = ["mcp", "import", config.to_str().unwrap(), "--share", "desk"];
        let rest = ["--replace", "--profile", "alice"];
        home.proofkin_ok(&[&args[..], &rest, access].concat())
    };
    let out = import(&[]);
    assert!(out.contains(desk), "{out}");
    let out = import(&["--access", "workspace-write"]);
    assert!(!out.contains("no task in"), "{out}");

    // Nothing is lower than read-only.
    let docs = "warning: no task in docs can use it: the folder allows at most read-only; offer \
                it with --access read-only";
    let out = add("docs", "browser", &["--access", "workspace-write"]);
    assert!(out.lines().any(|line| line.ends_with(docs)), "{out}");
    let shown = listed("docs/browser");
    assert!(shown.lines().any(|line| line.ends_with(docs)), "{shown}");

    // Within the folder's access, at it or below, neither says so.
    for (folder, name, access) in [
        ("desk", "write", &["--access", "workspace-write"][..]),
        ("desk", "read", &["--access", "read-only"]),
        ("docs", "read", &["--access", "read-only"]),
        ("lab", "browser", &[]),
    ] {
        let out = add(folder, name, access);
        let shown = listed(&format!("{folder}/{name}"));
        assert!(!out.contains("no task in"), "{folder}/{name}: {out}");
        assert!(!shown.contains("no task in"), "{shown}");
    }

    // One already offered is marked once its folder allows less, and keeps its access.
    share("lab", "workspace-write");
    let shown = listed("lab/browser");
    assert!(
        shown.contains("full+ access") && shown.contains("no task in lab can use it"),
        "{shown}"
    );
}

#[test]
fn mcp_add_offers_the_built_in_presets_at_read_only_unless_access_is_given() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.fake_npm();
    let folder = ["share", "add", "app", path, "--access", "workspace-write"];
    home.proofkin_ok(&[&folder[..], &["--profile", "alice"]].concat());
    let profile = Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    for preset in ["--devbox", "--azure-data-explorer"] {
        for (given, access) in [
            (&[][..], Access::ReadOnly),
            (&["--access", "workspace-write"], Access::WorkspaceWrite),
            (&["--access", "full"], Access::Full),
        ] {
            let args = ["mcp", "add", "app", "server", preset, "--profile", "alice"];
            let out = home.proofkin_ok(&[&args[..], given].concat());
            let says = format!("with at least {access} access");
            assert!(out.contains(&says), "{preset} {given:?}: {out}");
            let shares = profile.shares().unwrap();
            let saved = &shares.get("app").unwrap().mcp["server"];
            assert_eq!(saved.access, access, "{preset} {given:?}");
            assert_eq!(
                out.contains("no task in app can use it"),
                access == Access::Full,
                "{preset} {given:?}: {out}"
            );
        }
    }
}

#[test]
fn devbox_preset_takes_version() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    home.fake_npm();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let saved = |name: &str| -> Value {
        let shares: Value =
            serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
        shares["shares"][0]["mcp"][name].clone()
    };
    // It runs node on the install of its version in Proofkin's own folder.
    let script = |version: &str| {
        let script = home
            .path()
            .join("mcp")
            .join("devbox")
            .join(version)
            .join("node_modules")
            .join("@microsoft")
            .join("devbox-mcp")
            .join("dist")
            .join("devbox-mcp-server.mjs");
        json!([script.to_str().unwrap()])
    };

    // Without --version, the tested one.
    let out = home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "devbox",
        "--devbox",
        "--profile",
        "alice",
    ]);
    assert!(out.contains("devbox-mcp 0.0.3-alpha.4"), "{out}");
    let devbox = saved("devbox");
    assert_eq!(devbox["command"], "node");
    assert_eq!(devbox["args"], script("0.0.3-alpha.4"));
    assert_eq!(
        devbox["preset"],
        json!({"name": "devbox", "version": "0.0.3-alpha.4"})
    );

    // --version V runs V's install instead, with the same tools and rules.
    let out = home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "next",
        "--devbox",
        "--version",
        " 0.0.4-beta.1 ",
        "--profile",
        "alice",
    ]);
    assert!(out.contains("devbox-mcp 0.0.4-beta.1"), "{out}");
    let next = saved("next");
    assert_eq!(next["command"], "node");
    assert_eq!(next["args"], script("0.0.4-beta.1"));
    assert_eq!(
        next["preset"],
        json!({"name": "devbox", "version": "0.0.4-beta.1"})
    );
    assert_eq!(next["tools"], devbox["tools"]);
    assert_eq!(next["arg_rules"], devbox["arg_rules"]);
    let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    for version in ["0.0.3-alpha.4", "0.0.4-beta.1"] {
        let line = format!("Microsoft Dev Box (--devbox), @microsoft/devbox-mcp {version}");
        assert!(list.contains(&line), "{line}: {list}");
    }

    // Only an exact version, and only for a built-in server; nothing else is saved.
    for (args, error) in [
        (
            vec!["--devbox", "--version", "latest"],
            "isn't an exact version of @microsoft/devbox-mcp",
        ),
        (
            vec!["--devbox", "--version", "^0.0.3"],
            "a tag such as latest, or a range, can't be pinned",
        ),
        (
            vec!["--devbox", "--version", "0.0.3 --debug"],
            "isn't an exact version",
        ),
        (
            vec!["--devbox", "--version", "../0.0.3"],
            "isn't an exact version",
        ),
        (
            vec!["--devbox", "--version", "0.0.3-Alpha.4"],
            "isn't an exact version",
        ),
        (vec!["--version", "0.0.3-alpha.4"], "--devbox"),
        (
            vec!["--devbox", "--azure-data-explorer"],
            "cannot be used with",
        ),
        (
            vec![
                "--devbox",
                "--cluster-uri",
                "https://help.kusto.windows.net",
            ],
            "cannot be used with",
        ),
    ] {
        let mut all = vec!["mcp", "add", "app", "other"];
        all.extend(args.iter().copied());
        all.extend(["--profile", "alice"]);
        let ran = home.proofkin(&all);
        assert!(!ran.ok && ran.out.contains(error), "{args:?}: {}", ran.out);
    }
    assert!(saved("other").is_null());
    assert_eq!(
        home.proofkin_ok(&["mcp", "list", "--profile", "alice"]),
        list
    );
}

#[test]
fn devbox_preset_refuses_create_delete_repair_added_with_tool_and_allow_arg() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    home.fake_npm();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let saved = || -> Value {
        let shares: Value =
            serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
        shares["shares"][0]["mcp"]["devbox"].clone()
    };
    let add = |extra: &[&str]| {
        let mut args = vec!["mcp", "add", "app", "devbox", "--devbox"];
        args.extend(extra);
        args.extend(["--profile", "alice"]);
        home.proofkin(&args)
    };
    let never = "creating, deleting and repairing dev boxes are never allowed";

    // --allow-arg can't add them, with --tool naming their tool or not, in any case.
    for (rule, value) in [
        ("devbox_resource:operation=read,create", "operation=create"),
        ("devbox_resource:operation=delete", "operation=delete"),
        ("devbox_resource: Operation = Delete", "operation=Delete"),
        ("devbox_action:action=start,repair", "action=repair"),
        ("devbox_action:ACTION=REPAIR", "action=REPAIR"),
    ] {
        let tool = rule.split(':').next().unwrap();
        let says = format!("can't allow {value}: {never}");
        for args in [
            vec!["--allow-arg", rule],
            vec!["--tool", tool, "--allow-arg", rule],
        ] {
            let ran = add(&args);
            assert!(!ran.ok && ran.out.contains(&says), "{args:?}: {}", ran.out);
        }
    }

    // --tool can't add a tool that could: the one it leaves out, or one it doesn't have.
    let left_out = "not 'task_resource' (task_resource is left out: its runTasks runs \
                    commands on a dev box)";
    for (args, error) in [
        (vec!["--tool", "task_resource"], left_out),
        (
            vec![
                "--tool",
                "task_resource",
                "--allow-arg",
                "task_resource:operation=runTasks",
            ],
            left_out,
        ),
        (vec!["--tool", "devbox_create"], "not 'devbox_create'"),
    ] {
        let ran = add(&args);
        assert!(!ran.ok && ran.out.contains(error), "{args:?}: {}", ran.out);
    }
    assert!(saved().is_null(), "nothing was saved");

    // A rule that narrows what it allows is kept, on top of its own.
    let out = home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "devbox",
        "--devbox",
        "--tool",
        "devbox_action",
        "--allow-arg",
        "devbox_action:action=start",
        "--profile",
        "alice",
    ]);
    for rule in [
        "rule: --allow-arg devbox_action:action=start,stop,restart",
        "rule: --allow-arg devbox_action:action=start",
    ] {
        assert!(out.lines().any(|l| l.ends_with(rule)), "{rule}: {out}");
    }
    assert_eq!(
        saved()["arg_rules"],
        json!([
            {"rule": "allow", "tool": "devbox_action", "arg": "action",
             "values": ["start", "stop", "restart"]},
            {"rule": "allow", "tool": "devbox_action", "arg": "action", "values": ["start"]},
        ])
    );
}

/// The JSON lines of `file` in the fake npm's folder `npm`.
fn npm_lines(npm: &Path, file: &str) -> Vec<Value> {
    std::fs::read_to_string(npm.join(file))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The fake npm's runs: each one's arguments.
fn npm_runs(npm: &Path) -> Vec<Vec<String>> {
    npm_lines(npm, "calls.jsonl")
        .into_iter()
        .map(|run| serde_json::from_value(run["args"].clone()).unwrap())
        .collect()
}

/// The fake Dev Box server's starts: node's arguments for each, after node.
fn server_starts(npm: &Path) -> Vec<Value> {
    npm_lines(npm, "starts.jsonl")
        .into_iter()
        .filter_map(|line| line.get("start").map(|start| start["argv"].clone()))
        .collect()
}

/// The names in the folder Proofkin installs the Dev Box server's versions in, but for locks.
fn devbox_installs(home: &Home) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(home.path().join("mcp").join("devbox"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with(".lock-"))
        .collect();
    names.sort();
    names
}

#[test]
fn devbox_install_pins_version_with_npm_prefix() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let npm = home.fake_npm();
    let root = home.path().join("mcp").join("devbox");
    let add = |name: &str, extra: &[&str]| {
        let mut args = vec!["mcp", "add", "app", name, "--devbox"];
        args.extend(extra);
        args.extend(["--profile", "alice"]);
        home.proofkin(&args)
    };

    // An offer that doesn't hold is refused before anything is installed.
    let ran = add("devbox", &["--allow-arg", "devbox_action:action=repair"]);
    assert!(!ran.ok && ran.out.contains("never allowed"), "{}", ran.out);
    assert!(npm_runs(&npm).is_empty());

    // Added, it is installed once, with npm install --prefix into a new folder in Proofkin's own
    // folder, exactly the tested version, and that folder takes its place once checked.
    let ran = add("devbox", &[]);
    assert!(ran.ok, "{}", ran.out);
    let runs = npm_runs(&npm);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let prefix = Path::new(&runs[0][2]);
    assert_eq!(runs[0][..2], ["install", "--prefix"]);
    assert_eq!(prefix.parent(), Some(root.as_path()));
    let folder = prefix.file_name().unwrap().to_string_lossy();
    assert!(folder.starts_with(".partial-0.0.3-alpha.4-"), "{folder}");
    assert_eq!(
        runs[0][3..],
        [
            "--save-exact",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
            "@microsoft/devbox-mcp@0.0.3-alpha.4",
        ]
    );
    let install = root.join("0.0.3-alpha.4");
    let package = install
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp");
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(package.join("package.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["version"], "0.0.3-alpha.4");
    assert_eq!(devbox_installs(&home), ["0.0.3-alpha.4"]);
    let checked = format!("install: installed and checked in {}", install.display());
    assert!(ran.out.contains(&checked), "{}", ran.out);
    assert!(ran.out.contains(", just installed with npm"), "{}", ran.out);

    // Once: another server of that version uses the same install, checked again.
    let ran = add("again", &["--version", "0.0.3-alpha.4"]);
    assert!(ran.ok && ran.out.contains(&checked), "{}", ran.out);
    assert!(!ran.out.contains("just installed"), "{}", ran.out);
    assert_eq!(npm_runs(&npm).len(), 1);

    // Another version is installed in a folder of its own, beside it.
    let ran = add("next", &["--version", "0.0.4-beta.1"]);
    assert!(ran.ok, "{}", ran.out);
    let runs = npm_runs(&npm);
    assert_eq!(runs.len(), 2);
    assert_eq!(
        runs[1].last().map(String::as_str),
        Some("@microsoft/devbox-mcp@0.0.4-beta.1")
    );
    assert_eq!(devbox_installs(&home), ["0.0.3-alpha.4", "0.0.4-beta.1"]);

    // A version npm can't install isn't added, and leaves nothing behind.
    let registry = json!({"0.0.5": {"missing": true}});
    std::fs::write(npm.join("registry.json"), registry.to_string()).unwrap();
    let ran = add("five", &["--version", "0.0.5"]);
    for says in [
        "MCP server 'five' wasn't added",
        "couldn't install @microsoft/devbox-mcp 0.0.5",
        "No matching version found for @microsoft/devbox-mcp@0.0.5",
    ] {
        assert!(!ran.ok && ran.out.contains(says), "{says}: {}", ran.out);
    }
    assert_eq!(devbox_installs(&home), ["0.0.3-alpha.4", "0.0.4-beta.1"]);
    let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    assert!(
        list.contains("app/devbox") && list.contains("app/next") && !list.contains("app/five"),
        "{list}"
    );
}

#[test]
fn devbox_server_runs_with_node_not_npx() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let npm = home.fake_npm();
    home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "devbox",
        "--devbox",
        "--profile",
        "alice",
    ]);
    let script = home
        .path()
        .join("mcp")
        .join("devbox")
        .join("0.0.3-alpha.4")
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp")
        .join("dist")
        .join("devbox-mcp-server.mjs");
    let script = script.to_str().unwrap();

    // Tasks start it with node on its install's script, never with npx, which would install
    // the package again at each start.
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
    let shares: Value =
        serde_json::from_slice(&std::fs::read(profile.shares_path()).unwrap()).unwrap();
    let saved = &shares["shares"][0]["mcp"]["devbox"];
    assert_eq!(saved["command"], "node");
    assert_eq!(saved["args"], json!([script]));

    // Proofkin's check starts it so too: mcp list checks the install in use.
    let before = server_starts(&npm).len();
    let list = home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    assert!(list.contains(&format!("node {script}")), "{list}");
    let starts = server_starts(&npm);
    assert_eq!(starts.len(), before + 1);
    assert_eq!(starts[before], json!([script]));

    // npm only installed it, once.
    let runs = npm_runs(&npm);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0][0], "install");
}

#[test]
fn mcp_list_shows_devbox_rules() {
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let npm = home.fake_npm();
    home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "devbox",
        "--devbox",
        "--allow-arg",
        "devbox_action:action=start",
        "--profile",
        "alice",
    ]);
    home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "adx",
        "--azure-data-explorer",
        "--profile",
        "alice",
    ]);
    let list = || home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    let install = home.path().join("mcp").join("devbox").join("0.0.3-alpha.4");

    // Its version, its install, checked, and its rules: what it allows, and what it never does.
    let shown = list();
    let checked = format!(
        "install: installed and checked in {} (node v",
        install.display()
    );
    for line in [
        "preset: Microsoft Dev Box (--devbox), @microsoft/devbox-mcp 0.0.3-alpha.4, reads and \
         start, stop or restart; never create, delete or repair",
        &checked,
        "; it lists the tools of 0.0.3-alpha.4)",
        "never: creating, deleting and repairing dev boxes (devbox_resource operation=create or \
         delete, devbox_action action=repair), whatever rules are added",
        "rule: --allow-arg devbox_resource:operation=read",
        "rule: --allow-arg project_resource:operation=read",
        "rule: --allow-arg pool_resource:operation=read",
        "rule: --allow-arg schedule_resource:action=listAll",
        "rule: --allow-arg devbox_action:action=start,stop,restart",
        "rule: --allow-arg devbox_action:action=start",
    ] {
        assert!(shown.contains(line), "{line}: {shown}");
    }
    // Azure Data Explorer's server has no install of Proofkin's, nor more than its rules.
    assert_eq!(shown.matches(" install: ").count(), 1, "{shown}");
    assert_eq!(shown.matches(" never: ").count(), 1, "{shown}");

    // It shows the install as its check finds it now, and changes nothing.
    let runs = npm_runs(&npm).len();
    let script = install
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp")
        .join("dist")
        .join("devbox-mcp-server.mjs");
    std::fs::remove_file(script).unwrap();
    let broken = format!(
        "install: installed in {}, but broken (dist/devbox-mcp-server.mjs is missing): Proofkin \
         installs it again from scratch before it uses the server",
        install.display()
    );
    let shown = list();
    assert!(shown.contains(&broken), "{shown}");
    std::fs::remove_dir_all(&install).unwrap();
    let missing = format!(
        "install: not installed in {}: Proofkin installs it with npm before it uses the server",
        install.display()
    );
    let shown = list();
    assert!(shown.contains(&missing), "{shown}");
    assert_eq!(npm_runs(&npm).len(), runs, "listing installs nothing");
    assert!(!install.exists());
}

/// Set in the process [`make_devbox_ready`] starts: the Proofkin home whose Dev Box server it
/// makes ready.
const READY_HOME: &str = "PROOFKIN_TEST_DEVBOX_READY_HOME";

/// What a task or Chat does before it starts alice's Dev Box server `app/devbox` in `home`
/// ([`proofkin::mcp_preset::McpPreset::ready`]), in a process of its own whose Proofkin home and
/// npm are `home`'s, as an agent's are: whether it could, and what it printed.
fn make_devbox_ready(home: &Home) -> Ran {
    let test = "devbox_server_reinstalls_a_missing_or_broken_install_before_it_starts";
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(READY_HOME, home.path())
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_NPM", home.npm_dir().join(NPM_LAUNCHER))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    ran(out)
}

#[test]
fn devbox_server_reinstalls_a_missing_or_broken_install_before_it_starts() {
    // In the process make_devbox_ready starts: only what a task or Chat does first.
    if let Some(home) = std::env::var_os(READY_HOME) {
        let profile =
            proofkin::Profile::open_in(&Path::new(&home).join("profiles"), "alice").unwrap();
        let shares = profile.shares().unwrap();
        let server = &shares.get("app").unwrap().mcp["devbox"];
        let preset = server.preset.clone().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        if let Err(e) = runtime.block_on(preset.ready()) {
            panic!("the server can't start: {e:#}");
        }
        return;
    }
    let home = Home::new();
    let path = home.path().to_str().unwrap();
    home.proofkin_ok(&["share", "add", "app", path, "--profile", "alice"]);
    let npm = home.fake_npm();
    home.proofkin_ok(&[
        "mcp",
        "add",
        "app",
        "devbox",
        "--devbox",
        "--profile",
        "alice",
    ]);
    assert_eq!(npm_runs(&npm).len(), 1);
    let install = home.path().join("mcp").join("devbox").join("0.0.3-alpha.4");
    let script = install
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp")
        .join("dist")
        .join("devbox-mcp-server.mjs");
    let dependency = install
        .join("node_modules")
        .join("@azure")
        .join("msal-node-runtime");
    let list = || home.proofkin_ok(&["mcp", "list", "--profile", "alice"]);
    let checked = format!(
        "install: installed and checked in {} (node v",
        install.display()
    );

    // Whole, it is used as it is.
    let ran = make_devbox_ready(&home);
    assert!(ran.ok, "{}", ran.out);
    assert_eq!(npm_runs(&npm).len(), 1, "nothing was installed");

    // Broken as a start killed during npx's install once left it, a dependency without its
    // dist/, it is installed again from scratch with npm before the server starts.
    std::fs::remove_dir_all(dependency.join("dist")).unwrap();
    std::fs::write(install.join("left.txt"), "only in the broken install").unwrap();
    let shown = list();
    for says in [
        "but broken (the server didn't answer initialize: it stopped",
        "ERR_MODULE_NOT_FOUND",
    ] {
        assert!(shown.contains(says), "{says}: {shown}");
    }
    let ran = make_devbox_ready(&home);
    assert!(ran.ok, "{}", ran.out);
    let runs = npm_runs(&npm);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1][..2], ["install", "--prefix"]);
    assert_eq!(
        runs[1].last().map(String::as_str),
        Some("@microsoft/devbox-mcp@0.0.3-alpha.4")
    );
    assert!(!install.join("left.txt").exists(), "not from scratch");
    assert_eq!(devbox_installs(&home), ["0.0.3-alpha.4"]);
    let shown = list();
    assert!(shown.contains(&checked), "{shown}");

    // Missing, it is installed before the server starts.
    std::fs::remove_dir_all(&install).unwrap();
    let ran = make_devbox_ready(&home);
    assert!(ran.ok, "{}", ran.out);
    assert_eq!(npm_runs(&npm).len(), 3);
    assert!(script.is_file());
    let shown = list();
    assert!(shown.contains(&checked), "{shown}");

    // When npm can't install it again, the server isn't started: the task or Chat fails, saying
    // why, and the install in use stays as it was.
    std::fs::remove_file(&script).unwrap();
    let registry = json!({"0.0.3-alpha.4": {"killed": true}});
    std::fs::write(npm.join("registry.json"), registry.to_string()).unwrap();
    let ran = make_devbox_ready(&home);
    for says in [
        "the server can't start",
        "couldn't install @microsoft/devbox-mcp 0.0.3-alpha.4",
        "npm install @microsoft/devbox-mcp@0.0.3-alpha.4 failed",
    ] {
        assert!(!ran.ok && ran.out.contains(says), "{says}: {}", ran.out);
    }
    assert_eq!(npm_runs(&npm).len(), 4);
    assert!(
        install.is_dir() && !script.exists(),
        "the install in use changed"
    );
    assert_eq!(devbox_installs(&home), ["0.0.3-alpha.4"]);
}

#[test]
fn check_resolves_what_an_agent_asks_for_in_each_folder_and_grants_nothing() {
    let home = Home::new();
    // Signed in to Claude: its tasks may use MCP servers (Codex's can't).
    home.profile("alice", r#"{"claude": {"source": "login"}}"#);
    let app = home.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let app = app.to_str().unwrap();
    let share = |access: &str, checks: &[&str]| {
        let mut args = vec!["share", "add", "app", app, "--access", access];
        for check in checks {
            args.extend(["--check", check]);
        }
        args.extend(["--profile", "alice"]);
        home.proofkin_ok(&args);
    };
    let offer_pdf = |tools: &[&str]| {
        let mut args = vec!["mcp", "add", "app", "pdf", "--access", "read-only"];
        for tool in tools {
            args.extend(["--tool", tool]);
        }
        args.extend(["--profile", "alice", "--", "pdf-server", "--stdio"]);
        home.proofkin_ok(&args);
    };
    share("workspace-write", &[]);
    offer_pdf(&["read_pdf"]);
    // A peer on alice's allowlist, so there is one to leave as it is.
    let out = home.proofkin_ok(&["peers", "id", "--profile", "bob"]);
    let bob = out
        .split("endpoint id: ")
        .nth(1)
        .and_then(|rest| rest.get(..64))
        .expect(&out)
        .to_owned();
    home.proofkin_ok(&[
        "peers",
        "allow",
        &bob,
        "--name",
        "bob",
        "--profile",
        "alice",
    ]);
    home.ok(&[
        "new",
        "impl",
        "--template",
        "implementer",
        "--profile",
        "alice",
    ]);
    let mut blueprint = home.blueprint("impl");
    blueprint["capabilities"]["mcp"] = json!([{
        "server": "pdf",
        "tools": ["read_pdf", "search_pdf"],
        "why": "It reads the design documents it implements."
    }]);
    blueprint["model"]["needs_mcp"] = json!(true);
    let edit = ["edit", "impl", "--from", "-", "--profile", "alice"];
    assert!(home.run_with_stdin(&edit, &blueprint.to_string()).ok);
    let alice = home.path().join("profiles").join("alice");
    let stores = || ["shares.json", "peers.json"].map(|f| std::fs::read(alice.join(f)).unwrap());
    let before = stores();

    let out = home.ok(&["check", "impl", "--profile", "alice"]);
    assert!(
        out.contains("impl: no problems") && out.contains("no folders to resolve"),
        "{out}"
    );
    let out = home.fails(&[
        "check",
        "impl",
        "--folders",
        "app,data,ledger",
        "--profile",
        "alice",
    ]);
    for part in [
        "'app' gives tasks at most workspace-write access, and it asks for full",
        "--access full --profile alice",
        "'pdf' in 'app' doesn't offer search_pdf",
        "fix: proofkin mcp add app pdf --access read-only --tool read_pdf --tool search_pdf --profile alice",
        "'app' has no check 'test'",
        "--check test=<command>",
        "every deployed agent has its own data folder",
        "you share no folder 'ledger'",
        "fix: proofkin share add ledger <path> --profile alice",
        "in app: workspace-write access; MCP servers none; checks none",
    ] {
        assert!(out.contains(part), "{part:?} isn't in:\n{out}");
    }
    assert_eq!(
        stores(),
        before,
        "checking offers, shares and grants nothing"
    );

    // Once the folder offers what it asks for, as the fixes say, it resolves.
    share("full", &["test=cargo test"]);
    offer_pdf(&["read_pdf", "search_pdf"]);
    let out = home.ok(&["check", "impl", "--folders", "app", "--profile", "alice"]);
    assert!(
        out.contains("impl: no problems")
            && out.contains(
                "in app: full access; MCP servers pdf (read_pdf, search_pdf); checks test"
            ),
        "{out}"
    );
}

#[test]
fn a_workers_memory_copies_its_topics_with_their_marks_from_its_owner() {
    let home = Home::new();
    let knowledge = home.path().join("profiles").join("alice").join("knowledge");
    std::fs::create_dir_all(&knowledge).unwrap();
    std::fs::write(
        knowledge.join("glossary.md"),
        "# Glossary\n\nEBITDA: earnings before interest, taxes, depreciation and amortization.\n",
    )
    .unwrap();
    std::fs::write(
        knowledge.join("q3-board.md"),
        "---\norigin: workiq\nlabels: Confidential\n---\n# Q3 board\n\nRevenue was 12.\n",
    )
    .unwrap();
    home.proofkin_ok(&["worker", "create", "analyst", "--owner", "alice"]);
    let memory = |args: &[&str]| {
        let mut all = vec!["worker", "memory", "analyst"];
        all.extend(args);
        home.proofkin(&all)
    };

    let out = memory(&[]).out;
    assert!(
        out.contains("in front of every task: no knowledge") && out.contains("lessons: none"),
        "{out}"
    );
    let out = memory(&[
        "--context",
        "glossary,q3-board",
        "--lessons",
        "analyst-lessons",
        "--retention-days",
        "30",
    ]);
    assert!(out.ok, "{}", out.out);
    for part in [
        "copied from 'alice''s knowledge, with their marks: glossary, q3-board",
        "in front of every task: glossary, q3-board",
        "lessons: topic 'analyst-lessons', kept 30 days",
        "it takes effect when 'analyst' next starts",
    ] {
        assert!(out.out.contains(part), "{part:?} isn't in:\n{}", out.out);
    }
    let worker = home.path().join("profiles").join("analyst");
    let copied = std::fs::read_to_string(worker.join("knowledge").join("q3-board.md")).unwrap();
    assert!(
        copied.starts_with("---\norigin: workiq\nlabels: Confidential\n---\n")
            && copied.contains("copied from alice's knowledge")
            && copied.contains("Revenue was 12."),
        "{copied}"
    );
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(worker.join("profile.json")).unwrap())
            .unwrap();
    assert_eq!(
        config["memory"],
        json!({"context": ["glossary", "q3-board"], "lessons": "analyst-lessons", "retention_days": 30})
    );

    // Only its owner's topics, named one by one, and only on a digital worker.
    let out = memory(&["--context", "nope"]);
    assert!(
        !out.ok && out.out.contains("no topic 'nope'"),
        "{}",
        out.out
    );
    let out = memory(&["--context", "all"]);
    assert!(
        !out.ok && out.out.contains("name the topics it reads"),
        "{}",
        out.out
    );
    // The owner's decisions are private: a worker's memory doesn't take them (#1551).
    std::fs::write(
        knowledge.join("owner-decisions.md"),
        "# Owner decisions\n\n\
         - Release on Tuesdays only. (2026-12-08 10:15:02 UTC, in a Develop session)\n",
    )
    .unwrap();
    let out = memory(&["--context", "glossary,owner-decisions"]);
    assert!(
        !out.ok && out.out.contains("owner-decisions is private to alice"),
        "{}",
        out.out
    );
    assert!(!worker.join("knowledge").join("owner-decisions.md").exists());
    let out = memory(&["--lessons", "owner-decisions"]);
    assert!(
        !out.ok && out.out.contains("owner-decisions holds alice's decisions"),
        "{}",
        out.out
    );
    // Once the owner shares them, it copies them as any topic.
    proofkin::Profile::open_in(&home.path().join("profiles"), "alice")
        .unwrap()
        .knowledge()
        .set_sharing(
            "owner-decisions",
            Some(proofkin::knowledge::scope::Scope::Own),
            None,
        )
        .unwrap();
    let out = memory(&["--context", "glossary,owner-decisions"]);
    assert!(out.ok, "{}", out.out);
    let copied =
        std::fs::read_to_string(worker.join("knowledge").join("owner-decisions.md")).unwrap();
    assert!(
        copied.contains("copied from alice's knowledge")
            && copied.contains("- Release on Tuesdays only. (2026-12-08 10:15:02 UTC"),
        "{copied}"
    );
    let out = home.proofkin(&["worker", "memory", "alice", "--lessons", "x"]);
    assert!(
        !out.ok && out.out.contains("'alice' isn't a digital worker"),
        "{}",
        out.out
    );

    let out = memory(&["--off"]).out;
    assert!(
        out.contains("in front of every task: no knowledge") && out.contains("lessons: none"),
        "{out}"
    );
}

/// AC-8: evaluating says first what it would run (its cases with the built-in attacks, the
/// runs on each candidate) and runs nothing until it is confirmed with --yes.
#[test]
fn an_evaluation_shows_its_estimate_and_runs_nothing_until_it_is_confirmed() {
    let home = Home::new();
    home.ok(&[
        "new",
        "rev",
        "--template",
        "code-reviewer",
        "--profile",
        "alice",
    ]);
    let cases = home.blueprint("rev")["evals"]["cases"]
        .as_array()
        .unwrap()
        .len();
    let out = home.ok(&["evaluate", "rev", "--profile", "alice"]);
    let runs = (cases + 7) * 3;
    for part in [
        "candidates: codex (its default model)".to_owned(),
        format!(
            "estimate: {} cases (7 built-in adversarial) x 3 runs x 1 candidate = {runs} runs",
            cases + 7
        ),
        "nothing ran: run it with --yes (its tasks go to your evaluation worker alice-eval)"
            .to_owned(),
    ] {
        assert!(out.contains(&part), "{part:?} isn't in:\n{out}");
    }
    assert!(out.contains("rev: build "), "it is of a build: {out}");
    // Nothing was sent: there is no evaluation worker and no evaluation.
    let profiles = home.path().join("profiles");
    assert!(!profiles.join("alice-eval").exists());
    let agent = profiles
        .join("alice")
        .join("factory")
        .join("agents")
        .join("rev");
    assert!(!agent.join("evaluations").exists());
    assert!(
        !home
            .ok(&["show", "rev", "--profile", "alice"])
            .contains("evaluations")
    );

    // On other models, fewer times.
    let out = home.ok(&[
        "evaluate",
        "rev",
        "--candidate",
        "codex:gpt-5:high",
        "--candidate",
        "codex:gpt-5-mini",
        "--repetitions",
        "1",
        "--profile",
        "alice",
    ]);
    assert!(
        out.contains("candidates: codex gpt-5 (high reasoning); codex gpt-5-mini"),
        "{out}"
    );
    assert!(out.contains("x 1 run x 2 candidates"), "{out}");
    for (args, why) in [
        (vec!["--repetitions", "9"], "repetitions is 1 to 5"),
        (
            vec!["--candidate", "copilot:gpt-5"],
            "it can't be evaluated on copilot gpt-5: copilot isn't one of its providers",
        ),
        (vec!["--candidate", "codex"], "names no model"),
        (vec!["--candidate", "nobody:gpt-5"], "isn't a candidate"),
    ] {
        let mut all = vec!["evaluate", "rev", "--profile", "alice"];
        all.extend(args);
        let out = home.fails(&all);
        assert!(out.contains(why), "{why:?} isn't in:\n{out}");
    }
    // A draft with an error isn't evaluated.
    let original = home.blueprint("rev");
    let mut blueprint = original.clone();
    blueprint["skills"] = json!(["no-such-skill"]);
    let edit = ["edit", "rev", "--from", "-", "--profile", "alice"];
    assert!(home.run_with_stdin(&edit, &blueprint.to_string()).ok);
    let out = home.fails(&["evaluate", "rev", "--profile", "alice"]);
    assert!(
        out.contains("the draft has 1 error: fix it, then evaluate"),
        "{out}"
    );
    // A suite that doesn't prove a requirement is what's wrong with the request.
    let mut blueprint = original;
    blueprint["evals"]["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["requirement"] != "R2");
    assert!(home.run_with_stdin(&edit, &blueprint.to_string()).ok);
    let out = home.fails(&["evaluate", "rev", "--profile", "alice"]);
    assert!(
        out.contains(
            "its eval suite isn't valid: no case proves R2 with a deterministic expectation"
        ),
        "{out}"
    );
    let out = home.fails(&["report", "ev-20261124-091500-rev", "--profile", "alice"]);
    assert!(
        out.contains("there is no evaluation ev-20261124-091500-rev"),
        "{out}"
    );
}

/// Agents as code: `factory init` writes a folder whose agent:blueprint and agent:evals checks
/// pass (agent:report waits for a report), and a draft starts from it, with its fixtures.
#[test]
fn an_agent_kept_as_code_is_checked_in_its_folder_and_drafted_from_it() {
    let home = Home::new();
    let repo = home.path().join("repo");
    let dir = repo.to_str().unwrap();
    let out = home.ok(&["init", dir, "--name", "ask", "--profile", "alice"]);
    assert!(
        out.contains("wrote agent ask (template researcher)"),
        "{out}"
    );
    assert!(
        out.contains("agent/fixtures/README.md, agent/fixtures/src/main.py"),
        "the files its cases work on: {out}"
    );
    let blueprint: Value = serde_json::from_str(
        &std::fs::read_to_string(repo.join("agent").join("blueprint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(blueprint["name"], "ask");
    assert_eq!(
        blueprint["model"]["providers"],
        json!(["codex"]),
        "fit to alice"
    );
    assert!(
        blueprint.get("evals").is_none(),
        "its suite is in evals.json"
    );
    let out = home.fails(&["init", dir, "--name", "ask"]);
    assert!(out.contains("exists already"), "{out}");

    let checked = home.proofkin(&["spec", "check", "agent", "--dir", dir]);
    assert!(!checked.ok, "no report yet:\n{}", checked.out);
    for part in [
        "agent:blueprint: passed",
        "agent:evals: passed",
        "agent:report: FAILED",
        "agent/reports/ has no passed, verified evaluation of build",
    ] {
        assert!(
            checked.out.contains(part),
            "{part:?} isn't in:\n{}",
            checked.out
        );
    }
    let fixtures = repo.join("agent").join("fixtures");
    std::fs::write(fixtures.join("notes.md"), "# Notes\n").unwrap();
    let out = home.ok(&["check", "--file", dir, "--profile", "alice"]);
    assert!(out.contains(&format!("{dir}: no problems")), "{out}");
    let out = home.ok(&["new", "ask", "--from", dir, "--profile", "alice"]);
    assert!(out.contains("created draft ask (drafted from"), "{out}");
    assert!(
        out.contains("4 fixtures): no problems"),
        "the template's 3 and notes.md: {out}"
    );
    let copied = home
        .path()
        .join("profiles/alice/factory/agents/ask/fixtures/notes.md");
    assert!(copied.is_file());
    let out = home.fails(&["new", "other", "--from", dir, "--profile", "alice"]);
    assert!(out.contains("isn't named \"other\""), "{out}");
}

/// The agent factory's design package passes the checks its doc names
/// (docs/agent-factory.md): its stories and criteria, its API contract, and its
/// architecture, data, threats, tests and operations, as they say what was built.
#[test]
fn the_agent_factory_design_package_passes_the_checks_its_doc_names() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/agent-factory");
    for part in ["spec", "api", "design"] {
        let out = Command::new(EXE)
            .args(["spec", "check", part, "--dir"])
            .arg(&dir)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "spec check {part}: {text}");
        assert!(!text.contains("FAILED"), "spec check {part}: {text}");
    }
}

/// alice's agent `rep`, deployed as her digital worker `rep` in her folders `reports` and
/// `notes`. Its releases rest on made-up evaluations; the rest is as her commands do it.
struct Deployed {
    home: Home,
    work: tempfile::TempDir,
    alice: Profile,
    key: SecretKey,
    /// When its first release was deployed.
    since: String,
}

impl Deployed {
    /// Its release 1.0.0 asks for `capabilities`. alice's folders give at most `access`, have
    /// her check `test`, and offer two MCP servers: `pdf`, with two tools, and `wiki`, with all
    /// it has.
    fn new(access: Access, capabilities: Value) -> Self {
        let home = Home::new();
        let work = tempfile::tempdir().unwrap();
        let alice = Profile::open_in(&home.path().join("profiles"), "alice").unwrap();
        // Her commands find this key in her secrets, and the evaluations are signed with it.
        let key = SecretKey::generate();
        let secrets = alice.dir.join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        let hex = data_encoding::HEXLOWER.encode(&key.to_bytes());
        std::fs::write(secrets.join("identity"), hex).unwrap();
        for folder in ["reports", "notes"] {
            let path = work.path().join(folder);
            std::fs::create_dir(&path).unwrap();
            let checks = BTreeMap::from([("test".to_owned(), "cargo test".to_owned())]);
            alice
                .update_shares(|shares| {
                    shares.add_with(folder, &path, access, checks, false)?;
                    shares.add_mcp(folder, "pdf", server(&["read_pdf", "search_pdf"]))?;
                    shares.add_mcp(folder, "wiki", server(&[]))
                })
                .unwrap();
        }
        home.ok(&[
            "new",
            "rep",
            "--template",
            "researcher",
            "--profile",
            "alice",
        ]);
        let mut deployed = Self {
            home,
            work,
            alice,
            key,
            since: String::new(),
        };
        deployed.release(1, |blueprint| {
            blueprint["skills"] = json!([]);
            blueprint["capabilities"] = capabilities;
            blueprint["model"] = json!({
                "providers": ["copilot"],
                "needs_mcp": true,
                "prefer": "cost"
            });
            blueprint["deploy"] = json!({ "folders": ["reports", "notes"] });
        });
        deployed.since = now();
        deployed.deploy(&[]);
        assert_eq!(deployed.record().folders, ["reports", "notes"]);
        deployed
    }

    /// Releases rep's blueprint, changed with `change`, on its evaluation number `n`.
    fn release(&self, n: u32, change: impl FnOnce(&mut Value)) {
        let store = FactoryStore::of(&self.alice);
        let mut draft = store.draft("rep").unwrap().unwrap();
        change(&mut draft.blueprint);
        store.save_draft("rep", &draft, "alice", "edited").unwrap();
        let blueprint = from_value(&draft.blueprint).unwrap();
        let skills = Skills::new(self.alice.dir.join("skills"));
        let build = proofkin::factory::build::build(&blueprint, &skills).unwrap();
        store.save_build(&build).unwrap();
        let evaluation = factory_fixture::passed(&store, &blueprint, &build.hash, &self.key, n);
        let id = evaluation.id.as_str();
        self.home
            .ok(&["release", "rep", "--evaluation", id, "--profile", "alice"]);
        self.home.ok(&["approve", "rep", "--profile", "alice"]);
    }

    /// Releases rep with other instructions, which asks for what the release before did.
    fn release_again(&self) {
        self.release(2, |blueprint| {
            blueprint["instructions"] = json!("Answer from the reports, and cite each page.");
        });
    }

    /// Deploys rep's active release, with `options`.
    fn deploy(&self, options: &[&str]) {
        let args = ["deploy", "rep", "--no-canary", "--profile", "alice"];
        self.home.ok(&[&args[..], options].concat());
    }

    fn roll_back(&self) {
        let args = ["rollback", "rep", "--reason", "it guesses"];
        self.home
            .ok(&[&args[..], &["--profile", "alice"][..]].concat());
    }

    /// Changes alice's folders, and has her workers follow, as each of her commands does.
    fn change(&self, change: impl FnOnce(&mut ShareStore)) {
        let (_, _, followed) = follow::update_shares(&self.alice, |shares| {
            change(shares);
            Ok(())
        })
        .unwrap();
        assert_eq!(followed.failed, []);
    }

    /// Changes alice's folders alone: no worker hears of it.
    fn change_unseen(&self, change: impl FnOnce(&mut ShareStore)) {
        self.alice
            .update_shares(|shares| {
                change(shares);
                Ok(())
            })
            .unwrap();
    }

    /// Another folder on disk, to share in place of one.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.work.path().join(name);
        std::fs::create_dir(&path).unwrap();
        path
    }

    fn worker(&self) -> Profile {
        worker_of(&self.alice, "rep").unwrap()
    }

    /// The folder its worker shares as `name`.
    fn share(&self, name: &str) -> Option<Share> {
        self.worker().shares().unwrap().get(name).cloned()
    }

    /// Where alice shares `name`.
    fn owners_path(&self, name: &str) -> PathBuf {
        let shares = self.alice.shares().unwrap();
        shares.get(name).unwrap().path.clone()
    }

    /// The deployment's record.
    fn record(&self) -> DeploymentRecord {
        let state = FactoryStore::of(&self.alice).state("rep").unwrap().unwrap();
        state.deployment("rep").unwrap().clone()
    }

    /// Checks that the deployment's record says `expected` of its folders, in that order (which
    /// folder, how and what), each with when it happened, and that the agent's history says
    /// `by` made the last of them.
    fn recorded(&self, by: &str, expected: &[(&str, FolderHow, &str)]) {
        let followed = self.record().followed;
        let said: Vec<_> = followed
            .iter()
            .map(|c| (c.folder.as_str(), c.how, c.what.as_str()))
            .collect();
        assert_eq!(said, expected);
        for change in &followed {
            let at = &change.at;
            assert!(*at >= self.since && *at <= now(), "{change:?}");
        }
        let (folder, _, what) = expected.last().unwrap();
        let state = FactoryStore::of(&self.alice).state("rep").unwrap().unwrap();
        let line = format!("folder {folder} of its worker rep: {what}");
        let made = state.history.iter().rfind(|c| c.what == line);
        assert_eq!(made.map(|c| c.by.as_str()), Some(by), "{line}");
    }
}

/// An MCP server any task may use, with `tools` (none: all it has).
fn server(tools: &[&str]) -> McpServer {
    let mut server = McpServer::local("mcp-server", Vec::new());
    server.access = Access::ReadOnly;
    server.tools = tools.iter().map(|&t| t.to_owned()).collect();
    server
}

/// [`server`] as a worker has it, given from its owner's folder `folder`.
fn given(folder: &str, tools: &[&str]) -> McpServer {
    let mut server = server(tools);
    server.given_from = Some(folder.to_owned());
    server
}

/// Sets the most access of folder `name` in `shares`.
fn set_access(shares: &mut ShareStore, name: &str, access: Access) {
    let share = shares.shares.iter_mut().find(|s| s.name == name).unwrap();
    share.max_access = access;
}

/// What most of these releases ask for: to write, one tool of `pdf` and all of `wiki`.
fn writes_with_tools() -> Value {
    json!({
        "access": "workspace-write",
        "mcp": [
            { "server": "pdf", "tools": ["read_pdf"], "why": "Reports are PDF files" },
            { "server": "wiki", "tools": ["*"], "why": "Terms are in the wiki" }
        ],
        "delegate": false
    })
}

const LOWERED: &str = "most access lowered from workspace-write to read-only";
const NO_PDF: &str = "MCP server pdf removed";
const ONLY_SEARCH: &str = "MCP server wiki offers only search now";

#[test]
fn a_folder_its_owner_stops_sharing_goes_from_a_factory_agents_deployment() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let reports = rep.share("reports");
    rep.change(|shares| assert!(shares.remove("notes").unwrap()));
    assert_eq!(rep.share("notes"), None);
    assert_eq!(rep.share("reports"), reports);
    assert_eq!(rep.record().folders, ["reports"]);
    let gone = ("notes", FolderHow::Removed, "no longer shared");
    rep.recorded("alice", &[gone]);
}

/// `factory deploy`, `factory rollback` and `share remove` beside the running worker (#4420): it
/// lets its owner use the folders each command leaves it, at once and after its own next save of
/// its allowlist. A worker that doesn't answer has to be restarted, and the command says so.
#[test]
fn a_running_factory_worker_lets_its_owner_use_the_folders_each_command_leaves_it() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let worker = rep.worker();
    let _lock = worker.lock_instance().unwrap();
    // Its agent runs on the runtime's threads while the commands block this one.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (agent, _events) = runtime.block_on(async {
        let mut config = AgentConfig::new("rep", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = worker.trust().unwrap();
        config.pause_profile = Some(worker.clone());
        let (agent, events) = Agent::bind(config).await.unwrap();
        agent.watch_peer_control_commands(worker.clone(), None);
        (agent, events)
    });
    let saved = || {
        worker
            .trust()
            .unwrap()
            .get_by_name("alice")
            .unwrap()
            .clone()
    };
    let lets_use_notes = |what: &str| {
        let live = agent.trusted().get_by_name("alice").unwrap().clone();
        assert_eq!(live.shares, saved().shares, "{what}");
        live.shares.iter().any(|share| share == "notes")
    };
    let restart = "rep is running and didn't confirm";
    let run = |args: &[&str]| {
        let out = rep
            .home
            .proofkin_ok(&[args, &["--profile", "alice"]].concat());
        assert!(!out.contains(restart), "{out}");
    };
    assert!(lets_use_notes("before"));

    rep.release_again();
    let deploy = ["factory", "deploy", "rep", "--no-canary", "--folders"];
    run(&[&deploy[..], &["reports"]].concat());
    assert!(!lets_use_notes("deployed in reports only"));
    run(&["factory", "rollback", "rep", "--reason", "it guesses"]);
    lets_use_notes("rolled back");
    run(&[&deploy[..], &["reports,notes"]].concat());
    assert!(lets_use_notes("deployed in both again"));

    run(&["share", "remove", "notes"]);
    assert!(!lets_use_notes("no longer shared"));
    {
        let _in_runtime = runtime.enter();
        agent.set_peer_paused(&worker, "alice", true).unwrap();
    }
    assert!(!lets_use_notes("after the worker's save"));

    runtime.block_on(agent.shutdown());
    let remove = ["share", "remove", "reports", "--profile", "alice"];
    let out = rep.home.proofkin_ok(&remove);
    assert!(out.contains(restart), "{out}");
    assert!(!saved().shares.iter().any(|share| share == "reports"));
}

/// Its owner shares it with more access at the new path, which the worker doesn't get.
#[test]
fn a_folder_its_owner_moves_moves_in_a_factory_agents_deployment_at_the_agents_access() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let mut expected = rep.share("reports").unwrap();
    let new = rep.folder("new-reports");
    rep.change(|shares| {
        shares.add("reports", &new, Access::Full).unwrap();
    });
    assert_ne!(rep.owners_path("reports"), expected.path);
    expected.path = rep.owners_path("reports");
    assert_eq!(rep.share("reports"), Some(expected.clone()));
    assert_eq!(rep.record().folders, ["reports", "notes"]);
    let what = "moved to where its owner shares it now";
    rep.recorded("alice", &[("reports", FolderHow::Moved, what)]);

    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.share("reports"), Some(expected.clone()));
    rep.roll_back();
    assert_eq!(rep.share("reports"), Some(expected));
}

/// Its owner raising the access again raises neither the worker's nor what an upgrade or a
/// rollback gives it.
#[test]
fn a_folder_its_owner_narrows_stays_narrowed_in_a_factory_agents_deployment() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let access = |folder| rep.share(folder).unwrap().max_access;
    assert_eq!(access("reports"), Access::WorkspaceWrite);
    rep.change(|shares| set_access(shares, "reports", Access::ReadOnly));
    assert_eq!(access("reports"), Access::ReadOnly);
    let narrowed = ("reports", FolderHow::Narrowed, LOWERED);
    rep.recorded("alice", &[narrowed]);
    assert_eq!(rep.record().followed[0].access, Some(Access::ReadOnly));

    rep.change(|shares| set_access(shares, "reports", Access::Full));
    assert_eq!(access("reports"), Access::ReadOnly);
    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(access("reports"), Access::ReadOnly);
    rep.roll_back();
    assert_eq!(rep.record().version, "1.0.0");
    assert_eq!(access("reports"), Access::ReadOnly);
    assert_eq!(access("notes"), Access::WorkspaceWrite, "it wasn't lowered");
    rep.recorded("alice", &[narrowed]);
}

/// A worker that didn't follow when its owner's folders changed catches up before it takes a
/// task.
#[test]
fn a_factory_worker_lowered_as_it_starts_updates_its_deployment() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    rep.change_unseen(|shares| {
        set_access(shares, "reports", Access::ReadOnly);
        assert!(shares.remove_mcp("notes", "pdf").unwrap());
        shares
            .add_mcp("notes", "wiki", server(&["search"]))
            .unwrap();
        shares
            .edit_mcp("reports", "wiki", |wiki| {
                wiki.paused = true;
                wiki.access = Access::Full;
                Ok(())
            })
            .unwrap();
    });
    assert_eq!(rep.record().followed, []);
    let notes = follow::at_start(&rep.worker()).unwrap();
    assert_eq!(notes.len(), 5, "{notes:?}");
    let wiki = rep.share("reports").unwrap().mcp["wiki"].clone();
    assert_eq!((wiki.paused, wiki.access), (true, Access::Full));
    assert_eq!(rep.share("reports").unwrap().max_access, Access::ReadOnly);
    let kept = BTreeMap::from([("wiki".to_owned(), given("notes", &["search"]))]);
    assert_eq!(rep.share("notes").unwrap().mcp, kept);
    let recorded = [
        ("reports", FolderHow::Narrowed, LOWERED),
        ("notes", FolderHow::Narrowed, NO_PDF),
        ("notes", FolderHow::Narrowed, ONLY_SEARCH),
    ];
    rep.recorded("rep", &recorded);
    assert_eq!(follow::at_start(&rep.worker()).unwrap(), []);
    rep.recorded("rep", &recorded);
}

#[test]
fn an_mcp_server_its_owner_stops_offering_stays_off_a_factory_agents_deployment() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let mcp = || rep.share("reports").unwrap().mcp;
    let offered = [
        ("pdf", given("reports", &["read_pdf"])),
        ("wiki", given("reports", &[])),
    ];
    assert_eq!(mcp(), offered.map(|(n, s)| (n.to_owned(), s)).into());
    rep.change(|shares| {
        for folder in ["reports", "notes"] {
            assert!(shares.remove_mcp(folder, "pdf").unwrap());
        }
        shares
            .add_mcp("reports", "wiki", server(&["search"]))
            .unwrap();
    });
    let kept = BTreeMap::from([("wiki".to_owned(), given("reports", &["search"]))]);
    assert_eq!(mcp(), kept);
    let recorded = [
        ("reports", FolderHow::Narrowed, NO_PDF),
        ("reports", FolderHow::Narrowed, ONLY_SEARCH),
        ("notes", FolderHow::Narrowed, NO_PDF),
    ];
    rep.recorded("alice", &recorded);

    // Its cases would fail without the server, and that is no drift.
    let watch = ["watch", "rep", "--when", "daily 03:00", "--now"];
    let out = rep
        .home
        .ok(&[&watch[..], &["--profile", "alice"][..]].concat());
    let why = "its owner's folders no longer offer MCP server pdf";
    assert!(out.contains("skipped") && out.contains(why), "{out}");

    // An upgrade to a release that doesn't ask for it, and back to the one that did.
    rep.release(2, |blueprint| {
        let asks = blueprint["capabilities"]["mcp"].as_array_mut().unwrap();
        asks.retain(|ask| ask["server"] != "pdf");
    });
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(mcp(), kept);
    rep.roll_back();
    assert_eq!(rep.record().version, "1.0.0");
    assert_eq!(mcp(), kept);
    rep.recorded("alice", &recorded);
}

/// Its owner stops offering a server and all but one tool of another, then offers all of it
/// again before the upgrade: what the worker lost stays lost.
#[test]
fn an_mcp_server_or_tool_offered_again_stays_off_a_factory_agents_deployment() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let offers = |pdf: bool, wiki: &[&str]| {
        rep.change(|shares| {
            if pdf {
                let pdf = server(&["read_pdf", "search_pdf"]);
                shares.add_mcp("reports", "pdf", pdf).unwrap();
            } else {
                assert!(shares.remove_mcp("reports", "pdf").unwrap());
            }
            shares.add_mcp("reports", "wiki", server(wiki)).unwrap();
        });
    };
    offers(false, &["search"]);
    offers(true, &[]);
    let kept = BTreeMap::from([("wiki".to_owned(), given("reports", &["search"]))]);
    let mcp = |folder: &str| rep.share(folder).unwrap().mcp;
    assert_eq!(mcp("reports"), kept);
    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(mcp("reports"), kept);
    rep.roll_back();
    assert_eq!(rep.record().version, "1.0.0");
    assert_eq!(mcp("reports"), kept);
    // The other folder, whose servers stayed, has them all.
    let all = [
        ("pdf", given("notes", &["read_pdf"])),
        ("wiki", given("notes", &[])),
    ];
    assert_eq!(mcp("notes"), all.map(|(n, s)| (n.to_owned(), s)).into());
}

/// Its deployment's record is locked as its owner lowers a folder. The folder is lowered all the
/// same, and the record has it before anything goes by it: as the worker starts, or, when its
/// owner raised the access again meanwhile, as a release is deployed.
#[test]
fn a_factory_workers_folder_is_lowered_while_its_deployment_cant_record_it_yet() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let state = FactoryStore::of(&rep.alice).state_path("rep");
    let lock = state.with_file_name("state.json.lock");
    let access = |folder: &str| rep.share(folder).unwrap().max_access;
    let lower_locked = |folder: &str| {
        std::fs::write(&lock, "").unwrap();
        let (_, _, followed) = follow::update_shares(&rep.alice, |shares| {
            set_access(shares, folder, Access::ReadOnly);
            Ok(())
        })
        .unwrap();
        std::fs::remove_file(&lock).unwrap();
        assert_eq!((followed.changed.len(), followed.failed.len()), (1, 0));
        assert_eq!(followed.unrecorded[0].worker, "rep");
        let warned = followed.notes().into_iter().filter(|note| note.warn);
        assert_eq!(warned.count(), 1);
        assert_eq!(access(folder), Access::ReadOnly);
    };
    let reports = ("reports", FolderHow::Narrowed, LOWERED);
    let notes = ("notes", FolderHow::Narrowed, LOWERED);

    lower_locked("reports");
    assert_eq!(rep.record().followed, []);
    assert_eq!(follow::at_start(&rep.worker()).unwrap(), []);
    rep.recorded("alice", &[reports]);

    lower_locked("notes");
    rep.recorded("alice", &[reports]);
    rep.change_unseen(|shares| {
        set_access(shares, "reports", Access::Full);
        set_access(shares, "notes", Access::Full);
    });
    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(access("reports"), Access::ReadOnly);
    assert_eq!(access("notes"), Access::ReadOnly);
    let followed = rep.record().followed;
    let said = followed
        .iter()
        .map(|c| (c.folder.as_str(), c.how, c.what.as_str()));
    assert_eq!(said.collect::<Vec<_>>(), [reports, notes]);
}

/// Its worker misses that a folder is no longer shared, and its owner shares another under the
/// name before the upgrade.
#[test]
fn a_release_is_placed_only_once_its_factory_worker_followed_what_it_missed() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let file = rep.worker().shares_path();
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, "not JSON").unwrap();
    let removed = follow::update_shares(&rep.alice, |shares| shares.remove("notes"));
    assert_eq!(removed.unwrap().2.failed.len(), 1);
    std::fs::write(&file, good).unwrap();
    let other = rep.folder("other-notes");
    rep.change(|shares| {
        shares.add("notes", &other, Access::WorkspaceWrite).unwrap();
    });
    assert!(rep.share("notes").is_some());

    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(rep.share("notes"), None);
    assert_eq!(rep.record().folders, ["reports"]);
    rep.recorded(
        "alice",
        &[("notes", FolderHow::Removed, "no longer shared")],
    );
}

/// The access its allowlist gives its owner is its release's: a folder that goes takes none.
#[test]
fn a_factory_worker_keeps_its_releases_access_when_a_folder_goes() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let granted = || {
        let trust = rep.worker().trust().unwrap();
        trust.get_by_name("alice").unwrap().clone()
    };
    assert_eq!(granted().access, Access::WorkspaceWrite);
    rep.change(|shares| set_access(shares, "reports", Access::ReadOnly));
    rep.change(|shares| assert!(shares.remove("notes").unwrap()));
    assert!(!granted().shares.contains(&"notes".to_owned()));
    assert_eq!(granted().access, Access::WorkspaceWrite);
}

/// Its deployment's record can't be changed, so neither its folders nor its allowlist are.
#[test]
fn a_folder_isnt_taken_off_a_factory_worker_when_its_deployment_cant_record_it() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let other = rep.folder("other-notes");
    rep.change_unseen(|shares| {
        shares.add("notes", &other, Access::WorkspaceWrite).unwrap();
    });
    let granted = || {
        let trust = rep.worker().trust().unwrap();
        trust.get_by_name("alice").unwrap().shares.clone()
    };
    let (notes, before) = (rep.share("notes"), granted());
    assert!(notes.is_some() && before.iter().any(|folder| folder == "notes"));
    let state = FactoryStore::of(&rep.alice).state_path("rep");
    std::fs::write(state, "not JSON").unwrap();
    let error = take_off(&rep.alice, "rep", "notes").unwrap_err();
    assert!(
        format!("{error:#}").contains("recording it on its deployment"),
        "{error:#}"
    );
    assert_eq!(rep.share("notes"), notes);
    assert_eq!(granted(), before);
}

#[test]
fn a_factory_worker_gets_no_more_than_its_release_asks_when_its_owner_offers_more() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let before = rep.share("reports");
    rep.change(|shares| {
        set_access(shares, "reports", Access::Full);
        let checks = BTreeMap::from([("lint".to_owned(), "cargo clippy".to_owned())]);
        shares.set_checks("reports", checks).unwrap();
        shares.add_mcp("reports", "browser", server(&[])).unwrap();
    });
    assert_eq!(rep.share("reports"), before);
    assert_eq!(rep.record().followed, []);
}

#[test]
fn a_factory_workers_checks_follow_its_owners_only_where_its_release_asks_for_them() {
    let asks = json!({ "access": "full", "checks": ["test"], "delegate": false });
    let rep = Deployed::new(Access::Full, asks);
    let named = |checks: &[(&str, &str)]| -> BTreeMap<String, String> {
        let owned = checks.iter().map(|&(n, c)| (n.to_owned(), c.to_owned()));
        owned.collect()
    };
    let after = |checks| {
        rep.change(|shares| shares.set_checks("reports", checks).unwrap());
        rep.share("reports").unwrap().checks
    };
    let lint = ("lint", "cargo clippy");
    let test = ("test", "cargo nextest run");
    assert_eq!(after(named(&[lint, test])), named(&[test]));
    assert_eq!(rep.record().followed, [], "it lost nothing");
    assert_eq!(after(named(&[lint])), named(&[]));
    rep.recorded("alice", &[("reports", FolderHow::Narrowed, "no checks")]);
}

/// Its owner shares another folder under that name: neither an upgrade nor a rollback gives it
/// that one.
#[test]
fn a_folder_taken_off_a_factory_worker_goes_from_its_deployment_for_good() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    let other = rep.folder("other-notes");
    rep.change_unseen(|shares| {
        shares.add("notes", &other, Access::WorkspaceWrite).unwrap();
    });
    take_off(&rep.alice, "rep", "notes").unwrap();
    let stays_gone = || {
        assert_eq!(rep.share("notes"), None);
        assert_eq!(rep.record().folders, ["reports"]);
        let gone = ("notes", FolderHow::Removed, "taken off by its owner");
        rep.recorded("alice", &[gone]);
    };
    stays_gone();
    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    stays_gone();
    rep.roll_back();
    assert_eq!(rep.record().version, "1.0.0");
    stays_gone();
}

#[test]
fn an_upgrade_after_a_removal_brings_the_folder_back_only_when_it_is_named() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    rep.change(|shares| assert!(shares.remove("notes").unwrap()));
    let back = rep.folder("notes-again");
    rep.change(|shares| {
        shares.add("notes", &back, Access::WorkspaceWrite).unwrap();
        shares
            .add_mcp("notes", "pdf", server(&["read_pdf"]))
            .unwrap();
        shares.add_mcp("notes", "wiki", server(&[])).unwrap();
    });
    rep.release_again();
    rep.deploy(&[]);
    assert_eq!(rep.record().version, "1.0.1");
    assert_eq!(rep.record().folders, ["reports"]);
    assert_eq!(rep.share("notes"), None);
    let gone = ("notes", FolderHow::Removed, "no longer shared");
    rep.recorded("alice", &[gone]);

    rep.deploy(&["--folders", "reports,notes"]);
    assert_eq!(rep.record().folders, ["reports", "notes"]);
    assert_eq!(rep.record().followed, [], "notes starts over");
    assert_eq!(rep.share("notes").unwrap().path, rep.owners_path("notes"));

    rep.change(|shares| {
        for folder in ["reports", "notes"] {
            assert!(shares.remove(folder).unwrap());
        }
    });
    let out = rep.home.fails(&["deploy", "rep", "--profile", "alice"]);
    let why = "rep no longer works in reports, notes, which its release names";
    assert!(
        out.contains(why) && out.contains("(--folders A,B)"),
        "{out}"
    );
}

#[test]
fn a_rollback_after_a_removal_brings_back_no_folder_path_or_access() {
    let rep = Deployed::new(Access::WorkspaceWrite, writes_with_tools());
    rep.release_again();
    rep.deploy(&[]);
    let new = rep.folder("new-reports");
    rep.change(|shares| {
        assert!(shares.remove("notes").unwrap());
        shares.add("reports", &new, Access::ReadOnly).unwrap();
    });
    let reports = rep.share("reports").unwrap();
    assert_eq!(reports.max_access, Access::ReadOnly);
    let followed = rep.record().followed;
    rep.roll_back();
    let record = rep.record();
    assert_eq!(record.version, "1.0.0");
    assert_eq!(record.folders, ["reports"]);
    assert_eq!(record.followed, followed);
    assert_eq!(rep.share("notes"), None);
    assert_eq!(rep.share("reports"), Some(reports));
}
