//! Installing the Node bridge on machines without the source code, and `doctor`
//! checks of everything an agent needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::agent::{Agent, AgentConfig};
use crate::gh_auth::GhCli;
use crate::llm::Provider;
use crate::llm::copilot::find_copilot_cli;
use crate::mcp_preset::devbox::Install;
use crate::mcp_preset::{AzAccount, McpPreset};
use crate::profile::{CopilotAuth, GithubAuth, Profile, SecretStore, data_root};
use crate::protocol::{ShareTool, ShareToolchain, ToolchainOrigin};
use crate::repo_account::RepoAccount;
use crate::shares::Share;
use crate::toolchain::{CiHistory, Status as RustStatus};
use crate::work_drive::{MissingDrive, missing_drive};

/// Bridge sources compiled into the binary; `setup` writes them out and runs `npm ci`. The modules
/// come before `index.mjs`, which imports them, so that no new one starts without them.
const BRIDGE_FILES: &[(&str, &str)] = &[
    ("paths.mjs", include_str!("../bridge/paths.mjs")),
    ("shell_words.mjs", include_str!("../bridge/shell_words.mjs")),
    (
        "shell_patterns.mjs",
        include_str!("../bridge/shell_patterns.mjs"),
    ),
    (
        "shell_writes.mjs",
        include_str!("../bridge/shell_writes.mjs"),
    ),
    (
        "shell_places.mjs",
        include_str!("../bridge/shell_places.mjs"),
    ),
    ("index.mjs", include_str!("../bridge/index.mjs")),
    ("package.json", include_str!("../bridge/package.json")),
    (
        "package-lock.json",
        include_str!("../bridge/package-lock.json"),
    ),
];

pub fn installed_bridge_dir() -> Result<PathBuf> {
    Ok(data_root()?.join("bridge"))
}

/// Bridge script to use: `explicit` (`--bridge` / `PROOFKIN_BRIDGE`), else the one
/// installed by `setup`, else a source checkout's `bridge/` (development builds).
pub fn resolve_bridge(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(path) = explicit {
        return path;
    }
    let installed = installed_bridge_dir().map(|d| d.join("index.mjs"));
    if let Ok(path) = &installed
        && path.is_file()
    {
        return path.clone();
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("bridge");
    if dev.join("node_modules").is_dir() {
        return dev.join("index.mjs");
    }
    installed.unwrap_or(dev.join("index.mjs"))
}

/// `npm` (a `.cmd` shim on Windows, which `Command` can't run directly).
fn npm() -> Command {
    if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "npm"]);
        cmd
    } else {
        Command::new("npm")
    }
}

/// Writes the bridge to `~/.proofkin/bridge` and installs the pinned Claude Agent
/// SDK and Codex SDK packages (`npm ci`). `registry` overrides the npm registry.
pub fn install_bridge(registry: Option<&str>) -> Result<PathBuf> {
    let dir = installed_bridge_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    for (name, contents) in BRIDGE_FILES {
        std::fs::write(dir.join(name), contents).with_context(|| format!("writing {name}"))?;
    }
    let mut cmd = npm();
    cmd.args(["ci", "--omit=dev", "--no-audit", "--no-fund"])
        .current_dir(&dir);
    if let Some(registry) = registry {
        cmd.args(["--registry", registry]);
    }
    let status = cmd
        .status()
        .context("running npm (is Node.js installed?)")?;
    if !status.success() {
        bail!(
            "npm ci failed in {} ({status}); if your network blocks registry.npmjs.org, pass --registry <your-mirror>",
            dir.display()
        );
    }
    Ok(dir.join("index.mjs"))
}

/// Brings each tool a model's shell needs that `machine` has none of that will do (#4895), and
/// `say`s so, with its size. One that can't be brought is said with the reason and what helps,
/// and the setup goes on; so are all that are missing when it may not `bring` any.
pub async fn bring_tools(
    machine: &crate::brought_tools::missing::Machine,
    bring: bool,
    say: impl Fn(String),
) {
    for (tool, brought) in machine.tools() {
        let starts = || {
            let (name, version) = (tool.name, brought.version);
            say(format!(
                "bringing {name} ({version}), which this machine lacks..."
            ));
        };
        let state = machine.provide(tool, bring, starts).await;
        if let Some(text) = state.told(tool, brought) {
            say(text);
        }
    }
}

fn tool_version(program: &Path, arg: &str) -> Option<String> {
    let out = Command::new(program).arg(arg).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .next()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
}

/// Whether the drive that isn't mounted explains why there is no Rust to check: `rustc` isn't
/// on `PATH`, or it is rustup's, which starts and says it has no toolchain. One that can't
/// start, or fails otherwise, has another cause.
fn rust_on_drive(missing: &MissingDrive, rustc: Option<&Path>, rust: &dyn RustTools) -> bool {
    let Some(rustc) = rustc else {
        return missing.explains(crate::llm::policy::tools::RUST.name);
    };
    // The first when RUSTUP_HOME's drive is gone, the others when another drive has its letter.
    let no_toolchain = |line: &str| {
        line.contains("could not create home directory")
            || line.contains("no default is configured")
            || (line.contains("error: toolchain '") && line.contains("' is not installed"))
    };
    missing.has_toolchains()
        && matches!(
            rust.run(Path::new("."), &rustc.to_string_lossy(), &["--version"]),
            Err(ToolError::Failed(said)) if said.lines().any(no_toolchain)
        )
}

fn on_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|p| p.is_file())
}

fn report(ok: bool, what: &str, detail: impl AsRef<str>) -> bool {
    println!("{}", report_line(ok, what, detail.as_ref()));
    ok
}

pub(crate) fn report_line(ok: bool, what: &str, detail: &str) -> String {
    format!("  {} {what:<22} {detail}", if ok { "OK  " } else { "MISS" })
}

/// Doctor's line on whether a model step's sandboxed shell can link Rust code, and so build
/// and run tests, on a Windows worker with these build tools and denied paths (issue #1319),
/// with whether it can: OK only when the Copilot CLI starts with a developer prompt's MSVC
/// environment and the sandbox reads its folders, else what is missing (#1524). It doesn't
/// make the machine unready: only Rust steps need it.
pub fn model_linking_line(
    tools: &crate::llm::policy::BuildTools,
    denied: &[PathBuf],
) -> (bool, String) {
    let (ok, detail) = tools.link_readiness(denied);
    (ok, report_line(ok, "model linking (Rust)", &detail))
}

fn toolchain_home_lines(links: crate::llm::policy::ToolchainLinks) -> Vec<String> {
    let mut settings = Vec::new();
    if let Some(rustup) = links.resolved.rustup_home {
        settings.push(format!("RUSTUP_HOME={}", rustup.display()));
    }
    if let Some(cargo) = links.resolved.cargo_home {
        settings.push(format!("CARGO_HOME={}", cargo.display()));
        settings.push(format!("{} first on PATH", cargo.join("bin").display()));
    }
    let settings = settings.join(", ");
    let mut lines = Vec::new();
    for (var, home) in links.reachable {
        let detail = format!(
            "{var} ({}) is a link; the Copilot CLI starts with {settings}",
            home.display()
        );
        lines.push(report_line(true, "toolchain home", &detail));
    }
    for home in links.unreachable {
        lines.push(report_line(false, "toolchain home", &home.warning()));
    }
    lines
}

/// Doctor's lines for GitHub's answers about each of `repos` with `user`'s account: its
/// access, and a refusal for SAML single sign-on (with the authorization link), an IP allow
/// list or conditional access, or the enterprise boundary, each saying what to do (#1205).
/// Returns them with whether all were fine.
async fn github_policy_lines(
    repos: &[crate::github::Repo],
    user: &str,
    probe: &dyn crate::github_policy::RepoProbe,
) -> (bool, Vec<String>) {
    let mut ready = true;
    let mut lines = Vec::new();
    for repo in repos {
        let check = crate::github_policy::check_repo(probe, user, repo).await;
        ready &= check.ok;
        let what = match &check.policy {
            Some(policy) => format!("github {} ({policy})", repo.name),
            None => format!("github {}", repo.name),
        };
        lines.push(report_line(check.ok, &what, &check.said));
    }
    (ready, lines)
}

/// Doctor's lines for those of `repos` whose base branch requires signed commits, as `hub`
/// reads its rules (#1208): MISS when git isn't set to sign in the repository's clone, so
/// GitHub would refuse the commits of its tasks and rounds; OK when it is. Repositories
/// that don't require them, or whose rules can't be read, get no line. Returns them with
/// whether none was MISS.
async fn signing_lines(
    repos: &[crate::github::Repo],
    hub: &dyn crate::pulls::approvals::Hub,
) -> (bool, Vec<String>) {
    let mut ready = true;
    let mut lines = Vec::new();
    for repo in repos {
        let required =
            crate::pulls::approvals::signatures_required(hub, &repo.slug, &repo.branch).await;
        if !required.unwrap_or(false) {
            continue;
        }
        let signs = crate::authorship::git_settings(&repo.path).await.signs();
        ready &= signs;
        let what = format!("github {} (signed commits)", repo.name);
        let said = if signs {
            format!(
                "{}'s rules require signed commits on {}, and git signs them in its clone",
                repo.slug, repo.branch
            )
        } else {
            format!(
                "{}'s rules require signed commits on {}, and git isn't set to sign in its \
                 clone, so GitHub would refuse its pull requests' commits: set \
                 commit.gpgsign=true with your GPG key, or gpg.format=ssh with user.signingkey",
                repo.slug, repo.branch
            )
        };
        lines.push(report_line(signs, &what, &said));
    }
    (ready, lines)
}

/// Prints the GitHub checks of `profile`'s linked repositories; returns whether all passed.
async fn github_policy_ready(profile: &Profile) -> Result<bool> {
    let repos = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    if repos.is_empty() {
        println!(
            "  github  {:<14} no linked repository to check",
            profile.name
        );
        return Ok(true);
    }
    let account = match profile.github() {
        Ok(creds) => creds.with_token().await,
        Err(error) => Err(error),
    };
    let creds = match account {
        Ok(creds) => creds,
        Err(error) => return Ok(report(false, "github account", format!("{error:#}"))),
    };
    let user = creds.user.clone();
    let api = crate::tracker::GhApi::new(creds.clone());
    let api = ReadOnce::new(&api);
    let probe = crate::github_policy::GhProbe(creds);
    let (ready, lines) = github_policy_lines(&repos, &user, &probe).await;
    let (signed, signing) = signing_lines(&repos, &api).await;
    let rules = merge_rules_lines(&profile.dir, &repos, &api).await;
    for line in lines.into_iter().chain(signing).chain(rules) {
        println!("{line}");
    }
    Ok(ready && signed)
}

/// A [`Hub`](crate::pulls::approvals::Hub) that asks `hub` for each REST endpoint once and
/// answers it again as it did: Doctor's signed-commit check and the merge rules it keeps for
/// the fit report read the same rulesets and branch protection.
struct ReadOnce<'a> {
    hub: &'a dyn crate::pulls::approvals::Hub,
    answers: std::sync::Mutex<BTreeMap<String, std::result::Result<serde_json::Value, String>>>,
}

impl<'a> ReadOnce<'a> {
    fn new(hub: &'a dyn crate::pulls::approvals::Hub) -> Self {
        Self {
            hub,
            answers: std::sync::Mutex::default(),
        }
    }
}

#[async_trait::async_trait]
impl crate::pulls::approvals::Hub for ReadOnce<'_> {
    async fn get(&self, endpoint: &str) -> Result<serde_json::Value> {
        let kept = self.answers.lock().unwrap().get(endpoint).cloned();
        let answer = match kept {
            Some(answer) => answer,
            None => {
                let answer = self.hub.get(endpoint).await.map_err(|e| format!("{e:#}"));
                self.answers
                    .lock()
                    .unwrap()
                    .insert(endpoint.to_owned(), answer.clone());
                answer
            }
        };
        answer.map_err(anyhow::Error::msg)
    }

    async fn graphql(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<crate::tracker::Reply> {
        self.hub.graphql(query, variables).await
    }

    async fn post(&self, endpoint: &str, body: serde_json::Value) -> Result<()> {
        self.hub.post(endpoint, body).await
    }
}

/// Doctor's lines for the merge rules of each of `repos` on GitHub, read from the rulesets and
/// classic branch protection of its base branch as `hub` answers them (the reads of
/// [`signing_lines`]), which it keeps in the profile at `profile_dir` for the fit report (see
/// [`crate::repo_fit`]). They don't make the machine unready: rules that need a person only
/// hold pull requests for them.
async fn merge_rules_lines(
    profile_dir: &Path,
    repos: &[crate::github::Repo],
    hub: &dyn crate::pulls::approvals::Hub,
) -> Vec<String> {
    use crate::repo_account::{RepoHost, RepoRef};
    let mut lines = Vec::new();
    for repo in repos {
        if RepoHost::of_host(&repo.host) != RepoHost::Github {
            continue;
        }
        let rules = crate::repo_fit::github_rules(hub, &repo.slug, &repo.branch).await;
        let what = format!("github {} (merge rules)", repo.name);
        let said = match rules.unreadable.as_slice() {
            [] => format!(
                "read {}'s rules on {}: proofkin repo show {} says what a merge waits for",
                repo.slug, repo.branch, repo.name
            ),
            unread => format!("couldn't read {}", unread.join("; ")),
        };
        let ok = rules.unreadable.is_empty();
        let repo_ref = RepoRef {
            host: repo.host.clone(),
            slug: repo.slug.clone(),
        };
        match crate::repo_fit::keep_rules(profile_dir, &repo_ref, rules) {
            Ok(()) => lines.push(report_line(ok, &what, &said)),
            Err(e) => lines.push(report_line(
                false,
                &what,
                &format!("couldn't keep them for proofkin repo show: {e:#}"),
            )),
        }
    }
    lines
}

/// Doctor's lines on the GitHub event subscription of each of `profile`'s linked repositories,
/// and of each other one its running agent holds (#2522): listening since when, with the events
/// heard, or why its parts look instead. For one on github.com whose subscription isn't running,
/// it checks that gh has its webhook extension, and that the repository's account may manage
/// its webhooks (see [`github_events_row`]). They don't make the machine unready: looking is
/// the safety net.
async fn github_events_lines(profile: &Profile) -> Result<Vec<String>> {
    use crate::github_events::{self, Status, Why};
    let repos = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    let running = github_events::running(profile);
    let linked: BTreeMap<String, &crate::github::Repo> = repos
        .iter()
        .map(|repo| {
            let key = github_events::key(&format!("{}/{}", repo.host, repo.slug));
            (key, repo)
        })
        .collect();
    let rows = github_events::linked(
        linked.keys().cloned(),
        running.as_deref().unwrap_or_default(),
    );
    if rows.is_empty() {
        return Ok(vec![format!(
            "  events  {:<14} no linked repository to listen to",
            profile.name
        )]);
    }
    let gh = crate::repo_account::Cli::gh();
    let mut extension = None;
    let mut lines = Vec::new();
    for row in rows {
        let row = if matches!(
            row.status,
            Status::Looking {
                why: Why::NotStarted,
                ..
            }
        ) {
            if extension.is_none() {
                extension = Some(github_events::has_extension(&gh).await);
            }
            let extension = extension.as_ref().expect("it was just checked");
            let admin = match (extension, linked.get(&row.repo)) {
                (Ok(true), Some(repo)) => Some(manages_webhooks(profile, repo).await),
                _ => None,
            };
            github_events_row(row, running.is_some(), extension, admin)
        } else {
            row
        };
        lines.push(github_events_line(&row));
    }
    Ok(lines)
}

/// Whether the account `repo` is reached with may manage its webhooks, as `gh webhook forward`
/// needs: GitHub's answer of whether it is an admin of it.
async fn manages_webhooks(profile: &Profile, repo: &crate::github::Repo) -> Result<bool, String> {
    use crate::pulls::approvals::Hub;
    let gh = crate::repo_account::Cli::gh();
    let creds = crate::repo_account::github_for(profile, &repo.host, &repo.slug, &gh)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let api = crate::tracker::GhApi::new(creds);
    let answer = api
        .get(&format!("repos/{}", repo.slug))
        .await
        .map_err(|e| format!("{e:#}"))?;
    answer
        .pointer("/permissions/admin")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| "GitHub didn't say what the account may do there".to_owned())
}

/// A repository's subscription `row`, which hasn't started, as doctor finds it: looking because
/// gh has no webhook extension (`extension`) or the account may not manage its webhooks
/// (`admin`); else not started, saying why: no part of the running agent (`agent_runs`) needs
/// it now, or the agent isn't running, or what doctor couldn't tell.
fn github_events_row(
    row: crate::github_events::RepoStatus,
    agent_runs: bool,
    extension: &Result<bool, String>,
    admin: Option<Result<bool, String>>,
) -> crate::github_events::RepoStatus {
    use crate::github_events::{RepoStatus, Status, Why};
    let looking = |why, detail: Option<String>| {
        let status = Status::Looking { why, detail };
        RepoStatus::new(row.repo.clone(), status, row.holders, row.reconnects)
    };
    match (extension, admin) {
        // Another agent's forward listens for it: this one's gh and account don't matter.
        _ if matches!(
            row.status,
            Status::Looking {
                why: Why::Relayed,
                ..
            }
        ) =>
        {
            row
        }
        (Ok(false), _) => looking(Why::NoExtension, None),
        (Err(e), _) => looking(
            Why::NotStarted,
            Some(format!(
                "couldn't tell whether gh has its webhook extension: {e}"
            )),
        ),
        (Ok(true), Some(Ok(false))) => looking(
            Why::NoRight,
            Some(
                "ask an admin of the repository to make its account an admin, or connect it \
                 with an account that is one"
                    .to_owned(),
            ),
        ),
        (Ok(true), Some(Err(e))) => looking(
            Why::NotStarted,
            Some(format!(
                "couldn't read whether its account may manage its webhooks: {e}"
            )),
        ),
        _ if row.holders > 0 => row,
        _ if agent_runs => looking(
            Why::NotStarted,
            Some(
                "no plan, follow or Inbox source needs it now; it listens once one does".to_owned(),
            ),
        ),
        _ => looking(
            Why::NotStarted,
            Some(
                "the agent isn't running; it listens once a plan, a follow or the Inbox needs it"
                    .to_owned(),
            ),
        ),
    }
}

/// Doctor's line on a repository's subscription `row`: OK while it listens, with since when
/// and the events heard, or while it looks for a reason doctor can't name a fix for (its host,
/// no part needs it now, it reconnects); MISS while gh has no webhook extension or the account
/// may not manage the repository's webhooks, with the fix.
fn github_events_line(row: &crate::github_events::RepoStatus) -> String {
    use crate::github_events::{LOOK_DOWN, Status, Why};
    let what = format!("events {}", row.repo);
    let (ok, said) = match &row.status {
        Status::Listening { since, heard } => {
            let heard = if heard.is_empty() {
                "no events heard yet".to_owned()
            } else {
                let counts: Vec<String> = heard
                    .iter()
                    .map(|(event, count)| format!("{event} {count}"))
                    .collect();
                format!("heard {}", counts.join(", "))
            };
            let since = crate::runs::utc(*since);
            (true, format!("listening since {since} UTC; {heard}"))
        }
        Status::Looking {
            why: Why::Relayed,
            detail,
        } => {
            let said = Why::Relayed.says().to_owned();
            (
                true,
                detail
                    .as_ref()
                    .map_or(said.clone(), |d| format!("{said} ({d})")),
            )
        }
        Status::Looking { why, detail } => {
            let mut said = format!(
                "looks every {} s instead: {}",
                LOOK_DOWN.as_secs(),
                why.says()
            );
            if let Some(detail) = detail {
                said.push_str(&format!(" ({detail})"));
            }
            if let Some(fix) = why.fix() {
                said.push_str(&format!("; run: {fix}"));
            }
            let fixable = matches!(why, Why::NoExtension | Why::NoRight);
            (!fixable, said)
        }
    };
    report_line(ok, &what, &said)
}

/// The built-in MCP servers the profiles here offer or run (see [`presets_of`]).
fn offered_presets() -> Vec<(String, McpPreset)> {
    Profile::list()
        .unwrap_or_default()
        .iter()
        .filter_map(|name| Profile::open(name).ok())
        .flat_map(|profile| presets_of(&profile))
        .collect()
}

/// The built-in MCP servers `profile` offers, each with its profile, folder and name: "alice's
/// app/devbox". Also its agent's Dev Box waker, once its owner turned waking a member's Dev Box
/// on (#886, see [`crate::devbox_wake`]): "boss's Dev Box waker", which runs the Dev Box server
/// of the tested version with the owner's Azure sign-in.
fn presets_of(profile: &Profile) -> Vec<(String, McpPreset)> {
    let name = &profile.name;
    let mut offered = Vec::new();
    if let Ok(shares) = profile.shares() {
        for share in &shares.shares {
            for (server, mcp) in &share.mcp {
                if let Some(preset) = &mcp.preset {
                    offered.push((format!("{name}'s {}/{server}", share.name), preset.clone()));
                }
            }
        }
    }
    if profile
        .trust()
        .is_ok_and(|trust| !trust.devbox_wake.is_empty())
        && let Ok(waker) = McpPreset::devbox(None)
    {
        offered.push((format!("{name}'s Dev Box waker"), waker));
    }
    offered
}

/// Doctor's lines on the built-in MCP servers (#886): whether npx can start Azure Data
/// Explorer's (`node` and `npx` are what their `--version` says; none: not found), the Azure
/// sign-in it and Microsoft Dev Box's run with, as the Dev Box waker does (`account`, which keeps
/// only the user's and the subscription's names, never a token), and Dev Box's installs
/// ([`devbox_lines`]). Each is optional unless one of the servers `offered`
/// ([`offered_presets`]) needs it. With `node_on_drive`, Node.js is gone with a work drive that
/// isn't mounted: what only its absence causes is left out.
async fn built_in_mcp_lines(
    offered: &[(String, McpPreset)],
    node: Option<&str>,
    node_on_drive: bool,
    npx: Option<&str>,
    account: &AzAccount,
    install: impl Fn(&str) -> Result<Install>,
) -> Vec<String> {
    let adx = offered
        .iter()
        .any(|(_, preset)| matches!(preset, McpPreset::AzureDataExplorer { .. }));
    let line = |what: &str, needed: bool, flags: &str, (ok, detail): (bool, String)| {
        let detail = if ok || needed {
            detail
        } else {
            format!("optional; for {flags}: {detail}")
        };
        report_line(ok, what, &detail)
    };
    let mut lines = Vec::new();
    if !node_on_drive {
        lines.push(line(
            "npx (Data Explorer)",
            adx,
            "--azure-data-explorer",
            crate::mcp_preset::npx_ready(node, npx),
        ));
    }
    // Both built-in servers sign in with it, and so does the Dev Box waker.
    lines.push(line(
        "Azure sign-in",
        !offered.is_empty(),
        "--azure-data-explorer or --devbox",
        account.report(),
    ));
    lines.extend(devbox_lines(offered, install, node, node_on_drive).await);
    lines
}

/// Doctor's lines on the built-in Microsoft Dev Box MCP server (#886): for each version of its
/// package that servers `offered` run, with those servers, what the check its install gets
/// before Proofkin uses it finds, changing nothing ([`Install::check`]): Node.js 18 or later
/// runs it, it is installed in Proofkin's own folder, and its server answers and lists the
/// tools of the tested version (`tools/list`). `install` gives a version's install. With none
/// offered, optional: whether `node` (what `node --version` says; none: not found) can run one.
/// With `node_on_drive`, what only Node.js's absence causes is left out.
async fn devbox_lines(
    offered: &[(String, McpPreset)],
    install: impl Fn(&str) -> Result<Install>,
    node: Option<&str>,
    node_on_drive: bool,
) -> Vec<String> {
    const WHAT: &str = "Dev Box MCP server";
    let mut versions: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (server, preset) in offered {
        if let McpPreset::DevBox { version } = preset {
            versions.entry(version).or_default().push(server);
        }
    }
    if versions.is_empty() {
        if node_on_drive {
            return Vec::new();
        }
        let line = match crate::mcp_preset::devbox::node_ready(node) {
            Ok(node) => report_line(true, WHAT, &format!("none offered; node {node} can run it")),
            Err(why) => report_line(false, WHAT, &format!("optional; for --devbox: {why}")),
        };
        return vec![line];
    }
    let mut lines = Vec::new();
    for (version, servers) in versions {
        let what = format!(
            "{} {version} ({})",
            crate::mcp_preset::DEVBOX_PACKAGE,
            servers.join(", ")
        );
        lines.push(match install(version) {
            Ok(install) => {
                let found = install.check().await;
                let no_node = matches!(found, Err(crate::mcp_preset::devbox::Problem::Node(_)));
                if node_on_drive && no_node {
                    continue;
                }
                let status = install.status(&found);
                report_line(found.is_ok(), WHAT, &format!("{what}: {status}"))
            }
            Err(e) => report_line(false, WHAT, &format!("{what}: {e:#}")),
        });
    }
    lines
}

/// Why a program [`RustTools::run`] started didn't answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// It isn't installed (not on PATH).
    Missing,
    /// It ran and failed; what it said.
    Failed(String),
}

/// Runs the Rust toolchain's programs (`rustup`, `rustc`) in a folder for `doctor`, so tests
/// can use a fake rustup.
pub trait RustTools {
    /// Runs `program args` in `dir`; its standard output.
    fn run(&self, dir: &Path, program: &str, args: &[&str]) -> Result<String, ToolError>;
}

/// The machine's rustup and rustc. `RUSTUP_AUTO_INSTALL=0` keeps rustup (1.28.1 and later)
/// from installing a toolchain a folder names, so `doctor` changes nothing.
pub struct SystemRust;

impl RustTools for SystemRust {
    fn run(&self, dir: &Path, program: &str, args: &[&str]) -> Result<String, ToolError> {
        let out = Command::new(program)
            .args(args)
            .current_dir(dir)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => ToolError::Missing,
                _ => ToolError::Failed(e.to_string()),
            })?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(ToolError::Failed(if said.is_empty() {
            out.status.to_string()
        } else {
            said
        }))
    }
}

/// Where rustup took a folder's toolchain from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolchainSource {
    /// The machine's default (`rustup default`).
    Default,
    /// `rustup override set` on this folder or one above it.
    DirectoryOverride(PathBuf),
    /// `RUSTUP_TOOLCHAIN` in the environment.
    Environment,
    /// A `rust-toolchain.toml` (or `rust-toolchain`) file.
    ToolchainFile(PathBuf),
    /// Anything else, as rustup says it.
    Other(String),
}

impl ToolchainSource {
    /// Reads the reason rustup 1.27 and 1.28 give in parentheses.
    fn parse(reason: &str) -> Self {
        let path = || quoted(reason).map(PathBuf::from);
        if reason.contains("RUSTUP_TOOLCHAIN") {
            Self::Environment
        } else if reason.contains("directory override")
            && let Some(path) = path()
        {
            Self::DirectoryOverride(path)
        } else if reason.contains("overridden by")
            && let Some(path) = path()
        {
            Self::ToolchainFile(path)
        } else if reason.contains("default") {
            Self::Default
        } else if reason.is_empty() {
            Self::Other("rustup didn't say why".to_owned())
        } else {
            Self::Other(reason.to_owned())
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Default => "the default toolchain".to_owned(),
            Self::DirectoryOverride(path) => {
                format!("a directory override for {}", path.display())
            }
            Self::Environment => "RUSTUP_TOOLCHAIN in this shell".to_owned(),
            Self::ToolchainFile(path) => path.display().to_string(),
            Self::Other(reason) => reason.clone(),
        }
    }

    /// Where it comes from, without the path it names (what peers learn).
    fn origin(&self) -> ToolchainOrigin {
        match self {
            Self::Default => ToolchainOrigin::Default,
            Self::DirectoryOverride(_) => ToolchainOrigin::DirectoryOverride,
            Self::Environment => ToolchainOrigin::Environment,
            Self::ToolchainFile(_) => ToolchainOrigin::ToolchainFile,
            Self::Other(_) => ToolchainOrigin::Other,
        }
    }
}

/// The text between the first and the last `'`.
fn quoted(text: &str) -> Option<&str> {
    let (start, end) = (text.find('\'')?, text.rfind('\'')?);
    (end > start + 1).then(|| &text[start + 1..end])
}

/// The toolchain and why rustup chose it, from `rustup show active-toolchain`:
/// `stable-x86_64-pc-windows-msvc (default)`.
pub fn parse_active_toolchain(output: &str) -> Option<(String, ToolchainSource)> {
    let line = output.lines().map(str::trim).find(|l| !l.is_empty())?;
    let (name, reason) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let reason = reason.trim();
    let reason = reason
        .strip_prefix('(')
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or(reason);
    Some((name.to_owned(), ToolchainSource::parse(reason.trim())))
}

/// The `rust-version` in a root `Cargo.toml`: the package's, else the workspace's
/// (`[workspace.package]`, which `rust-version.workspace = true` takes).
pub fn rust_version(manifest: &str) -> Option<String> {
    let (mut table, mut package, mut workspace) = (String::new(), None, None);
    for line in manifest.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            let header = header.trim_start_matches('[');
            let header = header.split(']').next().unwrap_or_default();
            table = header.chars().filter(|c| !c.is_whitespace()).collect();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key: String = key
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
            .collect();
        let value = value.split('#').next().unwrap_or_default().trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .map(str::to_owned);
        match (table.as_str(), key.as_str()) {
            ("package", "rust-version") | ("", "package.rust-version") => package = value,
            ("workspace.package", "rust-version")
            | ("workspace", "package.rust-version")
            | ("", "workspace.package.rust-version") => workspace = value,
            _ => {}
        }
    }
    package.or(workspace)
}

/// `1.85`, `1.85.0` or `1.86.0-nightly` as numbers to compare.
pub(crate) fn version_parts(version: &str) -> Option<[u64; 3]> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(str::parse::<u64>);
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    parts.next().is_none().then_some([major, minor, patch])
}

/// What a folder's checks run of the Rust toolchain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CargoUse {
    cargo: bool,
    pub(crate) clippy: bool,
    pub(crate) rustfmt: bool,
}

/// Reads each check's command word by word (`cargo fmt --check && cargo clippy` runs both).
fn cargo_use(checks: &BTreeMap<String, String>) -> CargoUse {
    checks
        .values()
        .map(String::as_str)
        .map(command_cargo_use)
        .fold(CargoUse::default(), |all, one| CargoUse {
            cargo: all.cargo || one.cargo,
            clippy: all.clippy || one.clippy,
            rustfmt: all.rustfmt || one.rustfmt,
        })
}

/// What one check's command runs of the Rust toolchain.
pub(crate) fn command_cargo_use(command: &str) -> CargoUse {
    let mut uses = CargoUse::default();
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .map(|w| w.trim_matches(['"', '\'']))
        .filter(|w| !w.is_empty())
        .collect();
    for (i, word) in words.iter().enumerate() {
        let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let name = name.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(name.as_str()) {
            "cargo" => {
                uses.cargo = true;
                let subcommand = words[i + 1..]
                    .iter()
                    .copied()
                    .find(|w| !w.starts_with(['-', '+']));
                match subcommand {
                    Some("clippy") => uses.clippy = true,
                    Some("fmt") => uses.rustfmt = true,
                    _ => {}
                }
            }
            "cargo-clippy" | "clippy-driver" => uses.clippy = true,
            "rustfmt" => uses.rustfmt = true,
            _ => {}
        }
    }
    uses
}

/// What `doctor` found about the Rust toolchain in one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainCheck {
    /// The line's name: `rust <share>`, or `rust <share> worktrees` for the profile's
    /// worktree root.
    pub what: String,
    pub dir: PathBuf,
    pub toolchain: Option<String>,
    pub source: Option<ToolchainSource>,
    /// The version `rustc --version` says, e.g. `1.85.0`.
    pub rustc: Option<String>,
    /// The repository's `rust-version`, and whether `rustc` meets it (None: nothing to
    /// compare).
    pub rust_version: Option<String>,
    pub meets: Option<bool>,
    /// The components a check uses that aren't installed.
    pub missing: Vec<String>,
    /// What is as it should be.
    pub notes: Vec<String>,
    /// What is wrong, each with its fix.
    pub problems: Vec<String>,
}

impl ToolchainCheck {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// The toolchain and where it comes from, then what is right and what is wrong.
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        if let Some(toolchain) = &self.toolchain {
            let from = self.source.as_ref().map(ToolchainSource::describe);
            parts.push(format!("{toolchain} from {}", from.unwrap_or_default()));
        }
        parts.extend(self.notes.iter().cloned());
        parts.extend(self.problems.iter().cloned());
        parts.join("; ")
    }
}

/// What the folder's checks need of the toolchain.
struct Wanted<'a> {
    uses: CargoUse,
    rust_version: Option<&'a str>,
}

/// Checks the Rust toolchain a shared folder's checks get when they run Cargo: in `folder`,
/// and, for a folder shared with worktrees, in the profile's `worktree_root`, where tasks'
/// worktrees are made. Empty when no check runs Cargo. It only asks rustup and rustc.
pub fn check_rust_toolchains(
    tools: &dyn RustTools,
    share: &str,
    folder: &Path,
    checks: &BTreeMap<String, String>,
    worktree_root: Option<&Path>,
) -> Vec<ToolchainCheck> {
    let uses = cargo_use(checks);
    if !uses.cargo {
        return Vec::new();
    }
    let needed = std::fs::read_to_string(folder.join("Cargo.toml"))
        .ok()
        .and_then(|manifest| rust_version(&manifest));
    let wanted = Wanted {
        uses,
        rust_version: needed.as_deref(),
    };
    let mut found = vec![check_toolchain(
        tools,
        format!("rust {share}"),
        folder,
        &wanted,
        Place::Folder,
    )];
    if let Some(root) = worktree_root {
        // A worktree is a checkout, so it has the repository's toolchain file too.
        let toolchain_file = ["rust-toolchain.toml", "rust-toolchain"]
            .into_iter()
            .find(|name| folder.join(name).is_file());
        found.push(check_toolchain(
            tools,
            format!("rust {share} worktrees"),
            root,
            &wanted,
            Place::Worktrees { toolchain_file },
        ));
    }
    found
}

/// Which folder [`check_toolchain`] checks.
#[derive(Clone, Copy)]
enum Place {
    /// The shared folder itself.
    Folder,
    /// The profile's worktree root, and the repository's toolchain file if it has one.
    Worktrees {
        toolchain_file: Option<&'static str>,
    },
}

fn check_toolchain(
    tools: &dyn RustTools,
    what: String,
    dir: &Path,
    wanted: &Wanted,
    place: Place,
) -> ToolchainCheck {
    let mut check = ToolchainCheck {
        what,
        dir: dir.to_path_buf(),
        toolchain: None,
        source: None,
        rustc: None,
        rust_version: wanted.rust_version.map(str::to_owned),
        meets: None,
        missing: Vec::new(),
        notes: Vec::new(),
        problems: Vec::new(),
    };
    if !dir.is_dir() {
        match place {
            Place::Worktrees { .. } => check.notes.push(format!(
                "{} isn't made yet: run doctor again after a task's worktree is made there",
                dir.display()
            )),
            Place::Folder => check
                .problems
                .push(format!("the folder {} doesn't exist", dir.display())),
        }
        return check;
    }
    match tools.run(dir, "rustup", &["show", "active-toolchain"]) {
        Ok(out) => match parse_active_toolchain(&out) {
            Some((name, source)) => {
                check.toolchain = Some(name);
                check.source = Some(source);
            }
            None => check
                .problems
                .push("rustup names no active toolchain; fix: rustup default stable".to_owned()),
        },
        Err(ToolError::Missing) => check.problems.push(
            "rustup isn't installed; fix: install Rust with rustup (https://rustup.rs)".to_owned(),
        ),
        Err(ToolError::Failed(said)) => check.problems.push(format!(
            "rustup show active-toolchain failed: {}; fix: {}",
            first_line(&said),
            failure_fix(&said)
        )),
    }
    if check.source == Some(ToolchainSource::Default)
        && let Place::Worktrees {
            toolchain_file: Some(file),
        } = place
    {
        check.notes.push(format!(
            "no override here, so tasks' worktrees use the repository's {file} as the folder does"
        ));
        return check;
    }
    match tools.run(dir, "rustc", &["--version"]) {
        Ok(out) => check.rustc = out.split_whitespace().nth(1).map(str::to_owned),
        // rustup's problem above already says what to fix.
        Err(_) if !check.problems.is_empty() => {}
        Err(ToolError::Missing) => check.problems.push(
            "rustc isn't on PATH; fix: add Cargo's bin folder (~/.cargo/bin) to PATH".to_owned(),
        ),
        Err(ToolError::Failed(said)) => check.problems.push(format!(
            "rustc --version failed: {}; fix: {}",
            first_line(&said),
            failure_fix(&said)
        )),
    }
    let rustc = check.rustc.clone();
    match (wanted.rust_version, rustc.as_deref()) {
        (None, rustc) => check.notes.push(format!(
            "{}no rust-version in Cargo.toml to compare with",
            rustc.map(|v| format!("rustc {v}, ")).unwrap_or_default()
        )),
        (Some(need), Some(have)) => match (version_parts(have), version_parts(need)) {
            (Some(h), Some(n)) if h < n => {
                check.meets = Some(false);
                let fix = version_fix(&check, need);
                check.problems.push(format!(
                    "rustc {have} is older than rust-version {need}; fix: {fix}"
                ));
            }
            (Some(_), Some(_)) => {
                check.meets = Some(true);
                check
                    .notes
                    .push(format!("rustc {have} meets rust-version {need}"));
            }
            _ => check.notes.push(format!(
                "rustc {have}; can't compare it with rust-version {need}"
            )),
        },
        (Some(_), None) => {}
    }
    let components: Vec<&str> = [
        (wanted.uses.clippy, "clippy"),
        (wanted.uses.rustfmt, "rustfmt"),
    ]
    .into_iter()
    .filter_map(|(used, name)| used.then_some(name))
    .collect();
    if let Some(toolchain) = check.toolchain.clone()
        && !components.is_empty()
    {
        match tools.run(dir, "rustup", &["component", "list", "--installed"]) {
            Ok(list) => {
                let installed = |name: &str| {
                    list.lines()
                        .map(str::trim)
                        .any(|l| l == name || l.starts_with(&format!("{name}-")))
                };
                let (have, missing): (Vec<&str>, Vec<&str>) =
                    components.into_iter().partition(|c| installed(c));
                if !have.is_empty() {
                    check
                        .notes
                        .push(format!("{} installed", have.join(" and ")));
                }
                for component in missing {
                    check.missing.push(component.to_owned());
                    check.problems.push(format!(
                        "{component} isn't installed and a check uses it; \
                         fix: rustup component add {component} --toolchain {toolchain}"
                    ));
                }
            }
            Err(_) if !check.problems.is_empty() => {}
            Err(ToolError::Missing) => {}
            Err(ToolError::Failed(said)) => check.problems.push(format!(
                "rustup component list failed: {}; fix: {}",
                first_line(&said),
                failure_fix(&said)
            )),
        }
    }
    check
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(text)
}

/// The fix for a failed rustup or rustc: install the toolchain it names as missing.
fn failure_fix(said: &str) -> String {
    match quoted(first_line(said)) {
        Some(toolchain) if said.contains("not installed") => {
            format!("rustup toolchain install {toolchain}")
        }
        _ => "run rustup show to see what is wrong".to_owned(),
    }
}

/// How to get a toolchain at least `need`, by where the old one comes from.
fn version_fix(check: &ToolchainCheck, need: &str) -> String {
    let path = |path: &Path| {
        let text = path.display().to_string();
        if text.contains(char::is_whitespace) {
            format!("\"{text}\"")
        } else {
            text
        }
    };
    let toolchain = check.toolchain.as_deref().unwrap_or_default();
    match &check.source {
        _ if toolchain.starts_with("stable") => "rustup update stable".to_owned(),
        Some(ToolchainSource::Default) => format!(
            "rustup override set stable --path {} (or rustup default stable)",
            path(&check.dir)
        ),
        Some(ToolchainSource::DirectoryOverride(dir)) => {
            format!("rustup override set stable --path {}", path(dir))
        }
        Some(ToolchainSource::Environment) => "set RUSTUP_TOOLCHAIN=stable (or remove it) \
             where the agent starts, then restart the agent"
            .to_owned(),
        Some(ToolchainSource::ToolchainFile(file)) => format!(
            "the repository's {} pins {toolchain}: raise it to {need} or later",
            path(file)
        ),
        _ => "rustup update stable".to_owned(),
    }
}

/// How long an agent keeps what it measured of a folder's toolchain before measuring it again
/// (see [`Toolchains`]).
pub const TOOLCHAIN_EVERY: Duration = Duration::from_secs(60 * 60);

/// What peers learn about the Rust toolchain of `share`'s Cargo checks: measured as `doctor`
/// does, where they run (for a folder shared with worktrees, the profile's worktree root
/// `worktrees_dir`, unless it isn't made yet or uses the repository's toolchain file as the
/// folder does). Versions and where the toolchain comes from, never paths. None when no check
/// runs Cargo.
pub fn share_toolchain(
    tools: &dyn RustTools,
    share: &Share,
    worktrees_dir: &Path,
) -> Option<ShareToolchain> {
    let found = check_rust_toolchains(
        tools,
        &share.name,
        &share.path,
        &share.checks,
        share.worktrees.then_some(worktrees_dir),
    );
    toolchain_of(share, &found)
}

/// What peers learn about the Rust toolchain of `share`'s Cargo checks from what `doctor`
/// `found` of it (see [`share_toolchain`]).
fn toolchain_of(share: &Share, found: &[ToolchainCheck]) -> Option<ShareToolchain> {
    let place = found
        .iter()
        .rev()
        .find(|c| c.rustc.is_some() || !c.ok())
        .or(found.first())?;
    let missing = |component: &str| place.missing.iter().any(|m| m == component);
    let failing = share
        .checks
        .iter()
        .filter(|(_, command)| {
            let uses = command_cargo_use(command);
            uses.cargo
                && (place.rustc.is_none()
                    || place.meets == Some(false)
                    || (uses.clippy && missing("clippy"))
                    || (uses.rustfmt && missing("rustfmt")))
        })
        .map(|(name, _)| name.clone())
        .collect();
    Some(ShareToolchain {
        rustc: place.rustc.clone(),
        pinned: crate::toolchain::pinned(&share.path),
        source: place
            .source
            .as_ref()
            .map_or(ToolchainOrigin::Unknown, ToolchainSource::origin),
        rust_version: place.rust_version.clone(),
        meets: place.meets,
        missing: place.missing.clone(),
        failing,
    })
}

/// The toolchains an agent measured for its shared folders (see [`share_toolchain`]): each
/// folder is measured when it is first seen, then at most every [`TOOLCHAIN_EVERY`], or again
/// as soon as its path, checks or worktrees change.
#[derive(Default)]
pub struct Toolchains {
    measured: BTreeMap<String, Measured>,
}

struct Measured {
    of: (PathBuf, BTreeMap<String, String>, bool),
    at: Instant,
    toolchain: Option<ShareToolchain>,
}

fn measured_for(share: &Share) -> (PathBuf, BTreeMap<String, String>, bool) {
    (share.path.clone(), share.checks.clone(), share.worktrees)
}

impl Toolchains {
    /// The folders among `shares` to measure at `now`; it forgets folders no longer shared.
    pub fn due(&mut self, shares: &[Share], now: Instant) -> Vec<Share> {
        self.measured
            .retain(|name, _| shares.iter().any(|s| &s.name == name));
        shares
            .iter()
            .filter(|share| {
                self.measured.get(&share.name).is_none_or(|m| {
                    m.of != measured_for(share)
                        || now.saturating_duration_since(m.at) >= TOOLCHAIN_EVERY
                })
            })
            .cloned()
            .collect()
    }

    /// Keeps what was measured of `share` at `now`; returns whether it differs from what
    /// peers were told.
    pub fn record(
        &mut self,
        share: &Share,
        now: Instant,
        toolchain: Option<ShareToolchain>,
    ) -> bool {
        let changed = self.get(&share.name) != toolchain.as_ref();
        self.measured.insert(
            share.name.clone(),
            Measured {
                of: measured_for(share),
                at: now,
                toolchain,
            },
        );
        changed
    }

    /// What was last measured of the folder shared as `share`.
    pub fn get(&self, share: &str) -> Option<&ShareToolchain> {
        self.measured.get(share)?.toolchain.as_ref()
    }
}

fn rust_warning_line(worker: &str, status: &RustStatus) -> Option<String> {
    let warning = status.warning(worker)?;
    let share = crate::workiq::notice::clean_to(&status.share, 100);
    let warning = crate::workiq::notice::clean_to(&warning, 500);
    Some(format!("  WARN rust {share:<17} {warning}"))
}

/// The running agent already compared each connected worker's folders with its CI history.
fn peer_rust_lines(report: &crate::telemetry::MachinesReport) -> Vec<String> {
    let mut lines = Vec::new();
    for peer in &report.peers {
        for status in &peer.rust.rust_toolchains {
            if let Some(line) = rust_warning_line(&peer.name, status) {
                lines.push(line);
            }
        }
    }
    lines
}

/// Prints the Rust toolchain checks of `profile`'s shared folders whose checks run Cargo;
/// returns whether all passed, with what peers learn of each folder's toolchain.
fn rust_toolchains_ready(
    profile: &Profile,
    tools: &dyn RustTools,
) -> Result<(bool, BTreeMap<String, ShareToolchain>)> {
    let shares = profile.shares()?;
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    let ci = CiHistory::for_display(profile);
    let root = profile.worktrees_dir();
    let (mut ready, mut checked) = (true, false);
    let mut toolchains = BTreeMap::new();
    for share in &shares.shares {
        let worktree_root = share.worktrees.then_some(root.as_path());
        let found = check_rust_toolchains(
            tools,
            &share.name,
            &share.path,
            &share.checks,
            worktree_root,
        );
        for check in &found {
            checked = true;
            ready &= report(check.ok(), &check.what, check.detail());
        }
        if let Some(toolchain) = toolchain_of(share, &found) {
            let repo = repos
                .repos
                .iter()
                .find(|r| r.name == share.name && r.path == share.path)
                .map(|r| (r.host.as_str(), r.slug.as_str()));
            if let Some(status) = ci.folder(&share.name, &toolchain, repo)
                && let Some(line) = rust_warning_line(&profile.name, &status)
            {
                println!("{line}");
            }
            toolchains.insert(share.name.clone(), toolchain);
        }
    }
    if !checked {
        println!(
            "  rust    {:<14} no shared folder's checks run Cargo",
            profile.name
        );
    }
    Ok((ready, toolchains))
}

/// Prints the checks of the tools besides Rust's that `profile`'s shared folders' checks
/// need (Node and its package managers, Python, Go, the .NET SDK, Java, make), as `path` (a
/// PATH) finds them, each problem with its fix (#1154), through `say`; returns whether all
/// passed, with what peers learn of each folder's tools. It leaves out tools when the unmounted
/// work drive `missing` explains why they aren't on PATH.
fn check_tools_ready(
    profile: &Profile,
    path: &std::ffi::OsStr,
    missing: Option<&MissingDrive>,
    mut say: impl FnMut(String),
) -> Result<(bool, BTreeMap<String, Vec<ShareTool>>)> {
    let shares = profile.shares()?;
    let (mut ready, mut checked) = (true, false);
    let mut told = BTreeMap::new();
    for share in &shares.shares {
        let mut found =
            crate::check_tools::check_tools(&share.name, &share.path, &share.checks, path);
        checked |= !found.is_empty();
        let not_found = |problem: &String| problem.contains("(not on PATH)");
        found.retain(|check| {
            let program = check.tool.program();
            !(missing.is_some_and(|missing| missing.explains_program(program))
                && check.problems.iter().any(not_found))
        });
        for check in &found {
            ready &= check.ok();
            say(report_line(check.ok(), &check.what, &check.detail()));
        }
        told.insert(
            share.name.clone(),
            found.into_iter().map(crate::check_tools::told).collect(),
        );
    }
    if !checked {
        say(format!(
            "  tools   {:<14} no shared folder's checks run Node, Python, Go, .NET, Java or make",
            profile.name
        ));
    }
    Ok((ready, told))
}

/// Doctor's lines on the versions each project folder of `profile`'s shared folders asks for,
/// and whether the machine's own, as `path` (a PATH) finds them, fit (see [`crate::toolsets`],
/// issue #5035). They don't make the machine unready: no check may need them. A tool that isn't
/// on PATH is no misfit while `missing`, a work drive that isn't mounted, explains it.
fn project_version_lines(
    profile: &Profile,
    path: &std::ffi::OsStr,
    missing: Option<&MissingDrive>,
) -> Result<Vec<String>> {
    use crate::check_tools::{Machine, project_lines};
    let mut machine = Machine::new(path, missing);
    let mut lines = Vec::new();
    for share in &profile.shares()?.shares {
        // As with the checks' tools: a folder that isn't there has nothing to say.
        if !share.path.is_dir() {
            continue;
        }
        let found = crate::toolsets::resolve(&share.path);
        for line in project_lines(&share.name, &found, &mut machine) {
            lines.push(match line.fits {
                Some(fits) => report_line(fits, &line.what, &line.detail),
                None => format!("       {:<22} {}", line.what, line.detail),
            });
        }
    }
    if lines.is_empty() {
        lines.push(format!(
            "  versions {:<13} no shared folder has a file that asks for one",
            profile.name
        ));
    }
    Ok(lines)
}

/// Keeps what Doctor found of the tools each of `profile`'s shared folders' checks need, for
/// the fit report (see [`crate::repo_fit`]).
fn keep_tools(
    profile: &Profile,
    toolchains: BTreeMap<String, ShareToolchain>,
    tools: BTreeMap<String, Vec<ShareTool>>,
) {
    let at_ms = crate::check_history::now_ms();
    let mut seen: BTreeMap<String, crate::repo_fit::ToolsSeen> = tools
        .into_iter()
        .map(|(share, tools)| {
            let seen = crate::repo_fit::ToolsSeen {
                at_ms,
                toolchain: None,
                tools,
            };
            (share, seen)
        })
        .collect();
    for (share, toolchain) in toolchains {
        seen.entry(share)
            .or_insert_with(|| crate::repo_fit::ToolsSeen {
                at_ms,
                ..Default::default()
            })
            .toolchain = Some(toolchain);
    }
    if let Err(e) = crate::repo_fit::keep_tools(&profile.dir, seen) {
        println!("  could not keep the folders' tools for proofkin repo show: {e:#}");
    }
}

/// Whether `text`, a line on what a hook setup lacks, is on a hook tool that `missing` explains.
fn took_hook_tool(missing: &MissingDrive, text: &str) -> bool {
    use crate::hook_setup::Tool;
    [Tool::PreCommit, Tool::Lefthook, Tool::Node]
        .iter()
        .any(|tool| text.ends_with(tool.hint()) && missing.explains_program(tool.program()))
}

/// Doctor's lines on the git hook setups of each of `profile`'s shared folders (see
/// [`crate::hook_setup`]): which it has, or that it has none, and each hook tool or environment
/// they need that this machine lacks, with how to install it. They don't make the machine
/// unready: steps' commits don't run hooks. It leaves out a tool that isn't found while
/// `missing`, a work drive that isn't mounted, explains it.
fn hook_setup_lines(profile: &Profile, missing: Option<&MissingDrive>) -> Result<Vec<String>> {
    use crate::hook_setup::{Line, Worker, folder_lines};
    let took = |text: &str| missing.is_some_and(|missing| took_hook_tool(missing, text));
    let shares = profile.shares()?;
    if shares.shares.is_empty() {
        return Ok(vec![format!(
            "  hooks   {:<14} no shared folders",
            profile.name
        )]);
    }
    let worker = Worker::here();
    let mut lines = Vec::new();
    for share in &shares.shares {
        let what = format!("hooks of {}", share.name);
        for line in folder_lines(&share.path, &worker) {
            lines.push(match &line {
                Line::Ok(text) => report_line(true, &what, text),
                Line::Missing(text) if took(text) => continue,
                Line::Missing(text) => report_line(false, &what, text),
                Line::Note(text) => format!("       {what:<22} {text}"),
            });
        }
    }
    Ok(lines)
}

/// Doctor's lines on `profile`'s work folders for the OS `facts` tell of (see
/// [`crate::work_folders`]): what set its work folder, if one did (see [`crate::work_dir`]), and
/// its worktrees, clones and toolchain caches, each problem with what it costs and how to fix
/// it, and antivirus's share of the processors during its last checks as the Proofkin home
/// `home` kept it. They cost the checks time, not function, so they don't make the machine
/// unready.
pub(crate) fn work_folder_lines(
    profile: &Profile,
    facts: &dyn crate::work_folders::OsFacts,
    home: &Path,
) -> Vec<String> {
    use crate::work_folders::{antivirus, check, work_folders};
    let mut lines = vec![format!(
        "  Work folders of profile {} (its worktrees, clones and toolchain caches) on {}:",
        profile.name,
        facts.os().name()
    )];
    let env = profile.work_dir_env();
    if let Some(found) = crate::work_dir::finding(profile, env.as_deref()) {
        lines.push(found.line());
    }
    let share = antivirus::last_checks(home, &profile.name).unwrap_or_else(|e| {
        lines.push(format!(
            "  could not read what antivirus used during its last checks: {e:#}"
        ));
        None
    });
    let folders = work_folders(
        facts,
        &profile.worktrees_dir_with(env.as_deref()),
        &profile.repos_dir_with(env.as_deref()),
    );
    let found = check(facts, &profile.name, &folders, share.as_ref());
    lines.extend(found.iter().map(crate::work_folders::Finding::line));
    if facts.os() == crate::work_folders::Os::Windows {
        let drive =
            crate::work_drive::finding(home, &profile.name, facts, &|log| std::fs::read(log));
        lines.extend(drive.map(|found| found.line()));
    }
    lines
}

/// Where Playwright keeps its browsers, with `var` reading the environment:
/// PLAYWRIGHT_BROWSERS_PATH, else its cache folder for this system. `None`: inside each
/// project's node_modules (PLAYWRIGHT_BROWSERS_PATH=0), or no home folder.
pub fn playwright_browsers_dir(var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|v| !v.trim().is_empty());
    if let Some(path) = set("PLAYWRIGHT_BROWSERS_PATH") {
        return (path != "0").then(|| PathBuf::from(path));
    }
    if cfg!(windows) {
        return set("LOCALAPPDATA").map(|d| Path::new(&d).join("ms-playwright"));
    }
    let home = set("HOME")?;
    if cfg!(target_os = "macos") {
        return Some(Path::new(&home).join("Library/Caches/ms-playwright"));
    }
    let cache = set("XDG_CACHE_HOME").unwrap_or_else(|| format!("{home}/.cache"));
    Some(Path::new(&cache).join("ms-playwright"))
}

/// The browsers installed in Playwright's folder `dir`, e.g. `chromium-1140`, sorted.
pub fn playwright_browsers(dir: &Path) -> Vec<String> {
    let mut browsers: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            ["chromium", "firefox", "webkit"]
                .iter()
                .any(|b| name.starts_with(&format!("{b}-")))
        })
        .collect();
    browsers.sort();
    browsers
}

/// Whether `e2e` checks can run here, and what to do if not: Node.js 18+ (`node`, its
/// `--version`) and a browser installed in Playwright's folder `browsers` (see
/// [`playwright_browsers_dir`]).
pub fn e2e_readiness(node: Option<&str>, browsers: Option<&Path>) -> (bool, String) {
    let major = node.and_then(|v| {
        v.trim()
            .trim_start_matches('v')
            .split('.')
            .next()?
            .parse()
            .ok()
    });
    let Some(version) = node.filter(|_| major.is_some_and(|m: u32| m >= 18)) else {
        let found = node.map(|v| format!(" (found {v})")).unwrap_or_default();
        return (
            false,
            format!(
                "Node.js 18+ is needed{found}: install it from nodejs.org, then: npx playwright install --with-deps chromium"
            ),
        );
    };
    let Some(dir) = browsers else {
        return (
            true,
            format!("node {version}; browsers in each project's node_modules"),
        );
    };
    let installed = playwright_browsers(dir);
    if installed.is_empty() {
        return (
            false,
            format!(
                "node {version}; no Playwright browser in {}: run npx playwright install --with-deps chromium",
                dir.display()
            ),
        );
    }
    (
        true,
        format!("node {version}; browsers: {}", installed.join(", ")),
    )
}

/// Whether the `e2e` check of the folder `share` can run here when it runs the script for a
/// change's browser tests (#5195), with the Playwright version its lockfile asks for and what
/// is missing; `None` for any other command. Besides [`e2e_readiness`], that check needs the
/// script, the lockfile, npm, Cargo and Chromium. `path` is the PATH its tools are looked for
/// on. It installs nothing and doesn't use the network.
fn changed_e2e_readiness(
    share: &Share,
    node: Option<&str>,
    browsers: Option<&Path>,
    path: &std::ffi::OsStr,
) -> Option<(bool, String)> {
    use crate::check_tools::{Tool, check_tools, find_program};
    let script = crate::e2e::changed_script(share.checks.get(crate::e2e::CHECK)?)?;
    let locked = crate::e2e::locked_playwright(&share.path);
    let mut problems = Vec::new();
    if !share.path.join(script).is_file() {
        problems.push(format!("{script} is missing"));
    }
    if let Err(e) = &locked {
        problems.push(format!("{e:#}"));
    }
    let install = BTreeMap::from([(crate::e2e::CHECK.to_owned(), "npm ci".to_owned())]);
    problems.extend(
        check_tools(&share.name, &share.path.join("e2e"), &install, path)
            .into_iter()
            // The line starts with a missing Node.js.
            .filter(|check| node.is_some() || check.tool != Tool::Node)
            .flat_map(|check| check.problems),
    );
    if find_program(path, "cargo").is_none() {
        problems.push(
            "Cargo isn't installed (not on PATH) and the check builds its test agent with it; \
             fix: install Rust with rustup (https://rustup.rs)"
                .to_owned(),
        );
    }
    if let (Ok(version), Some(dir)) = (&locked, browsers)
        && !playwright_browsers(dir)
            .iter()
            .any(|browser| browser.starts_with("chromium-"))
    {
        problems.push(format!(
            "no Chromium for it; fix: npx playwright@{version} install --with-deps chromium"
        ));
    }
    let asks = locked
        .map(|version| format!("{} asks for Playwright {version}", crate::e2e::LOCKFILE))
        .ok();
    let ok = problems.is_empty();
    let said: Vec<String> = asks.into_iter().chain(problems).collect();
    Some((ok, format!("{}: {}", share.name, said.join("; "))))
}

/// Doctor's `e2e` detail for the folders `shares` that have an `e2e` check, and whether those
/// checks can run: [`e2e_readiness`], then each folder's [`changed_e2e_readiness`].
fn e2e_detail(
    shares: &[Share],
    node: Option<&str>,
    browsers: Option<&Path>,
    path: &std::ffi::OsStr,
) -> (bool, String) {
    let (mut ok, mut detail) = e2e_readiness(node, browsers);
    for share in shares {
        if let Some((can_run, said)) = changed_e2e_readiness(share, node, browsers, path) {
            ok &= can_run;
            detail.push_str("; ");
            detail.push_str(&said);
        }
    }
    (ok, detail)
}

/// Reports whether `e2e` checks (Playwright tests) can run here. Optional unless a folder of
/// `profile` (or of any profile, without one) has an `e2e` check.
fn e2e_ready(profile: Option<&Profile>) -> bool {
    let with_e2e = |profile: &Profile| -> Vec<Share> {
        let mut shares = profile.shares().map(|s| s.shares).unwrap_or_default();
        shares.retain(|s| s.checks.contains_key(crate::e2e::CHECK));
        shares
    };
    let shares = match profile {
        Some(profile) => with_e2e(profile),
        None => Profile::list()
            .unwrap_or_default()
            .iter()
            .filter_map(|name| Profile::open(name).ok())
            .flat_map(|profile| with_e2e(&profile))
            .collect(),
    };
    let needed = !shares.is_empty();
    let node = on_path("node").and_then(|node| tool_version(&node, "--version"));
    let browsers = playwright_browsers_dir(|name| std::env::var(name).ok());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let (ok, detail) = e2e_detail(&shares, node.as_deref(), browsers.as_deref(), &path);
    let detail = if ok || needed {
        detail
    } else {
        format!("optional; for e2e checks: {detail}")
    };
    report(ok, "e2e (Playwright)", detail) || !needed
}

/// Doctor's lines for profile `profile`'s machine, as its agent tells its bosses (#2311, #886):
/// whether it is company-managed and how it knows it (as its owner set it, else as `probe`, such
/// as `dsregcmd /status` or `profiles status -type enrollment`, found it: `detected`), or that it
/// is unknown, why, and how to set it; then the Microsoft Dev Box its owner set it is, or that
/// none is set and how to set it. A digital worker goes by its owner's settings where it sets
/// none.
fn machine_lines(
    profile: &Profile,
    detected: &Result<crate::device::Management>,
    probe: Option<&str>,
) -> [String; 2] {
    use crate::device::Management;
    let name = &profile.name;
    let line = |what: &str, said: &str| format!("  {what:<7} {name:<14} {said}");
    let settings = match profile.machine_settings() {
        Ok(settings) => settings,
        Err(error) => {
            let said = format!("what its owner set of this machine can't be read: {error:#}");
            return [line("device", &said), line("devbox", &said)];
        }
    };
    let found = crate::device::detected_words(detected, probe);
    let stays_off = "work repositories and Microsoft 365 content stay off it";
    let device = match (settings.device, detected) {
        (Some(Management::Managed), _) => format!("managed, as you set it ({found})"),
        (Some(management), _) => format!(
            "{}, as you set it ({found}): {stays_off}",
            management.as_str()
        ),
        (None, Ok(Management::Managed)) => {
            format!("managed, as {} says", probe.unwrap_or("the machine"))
        }
        (None, Ok(Management::Personal)) => format!(
            "personal, as {} says: {stays_off}",
            probe.unwrap_or("the machine")
        ),
        (None, _) => format!(
            "unknown: {found}; {stays_off} until you set it: proofkin agent device \
             managed|personal --profile {name}"
        ),
    };
    let devbox = match &settings.devbox {
        Some(devbox) => format!("{devbox}, as you set it"),
        None => format!(
            "none set; to name the Microsoft Dev Box this machine is: proofkin agent devbox \
             --dev-center NAME --project NAME --name NAME --profile {name}"
        ),
    };
    [line("device", &device), line("devbox", &devbox)]
}

/// Doctor's lines on the GitHub CLI accounts of `profile` (a digital worker's owner's), none
/// without one: that its agent asks gh for the token each time, with the token's expiry when
/// the account's host says one, and gh's setting for new sign-ins, when gh knows it. They are
/// for information: what gh or GitHub doesn't say doesn't make the machine unready. `said`
/// keeps what was found of each account, as profiles share them.
async fn gh_account_lines(
    profile: &Profile,
    gh: &GhCli,
    said: &mut BTreeMap<(String, String), String>,
) -> Vec<String> {
    let Ok(owner) = profile.account_profile() else {
        return Vec::new();
    };
    let mut accounts = BTreeSet::new();
    if let Some(GithubAuth::Gh { user, host }) = &owner.config.github {
        accounts.insert((host.to_lowercase(), user.clone()));
    }
    if let Some(CopilotAuth::Gh { user, host }) = &owner.config.copilot {
        accounts.insert((host.to_lowercase(), user.clone()));
    }
    for kept in crate::repo_account::kept_github_accounts(&owner).unwrap_or_default() {
        if let RepoAccount::GhAuth { user } = kept.account {
            accounts.insert((kept.repo.host.to_lowercase(), user));
        }
    }
    if accounts.is_empty() {
        return Vec::new();
    }
    let line = |said: &str| format!("  {:<7} {:<14} {said}", "gh", profile.name);
    let mut lines = Vec::new();
    for (host, login) in accounts {
        let key = (host.clone(), login.to_lowercase());
        if !said.contains_key(&key) {
            let now = match gh.token(&host, &login).await {
                Ok(token) => match gh.token_expiry(&host, &token).await {
                    Some(expiry) => format!("; the token it gives now expires {expiry}"),
                    None => String::new(),
                },
                Err(e) => format!("; it gives none now: {e}"),
            };
            said.insert(key.clone(), now);
        }
        lines.push(line(&format!(
            "{login} on {host}: this agent reads the token from gh each time it uses it, so a \
             new one needs no restart{}",
            said[&key]
        )));
    }
    if let Some(expiring) = gh.expiring_credentials().await {
        let (setting, new) = if expiring {
            ("enabled", "expire and are renewed by gh")
        } else {
            ("disabled", "don't expire")
        };
        lines.push(line(&format!(
            "expiring_credentials is {setting}: new gh sign-ins on this machine {new} (it says \
             nothing of the ones gh has)"
        )));
    }
    lines
}

/// The work drive of `profile`, else of the first profile that has one, that isn't mounted.
fn missing_work_drive(
    profile: Option<&Profile>,
    facts: &dyn crate::work_folders::OsFacts,
    home: &Path,
) -> Result<Option<MissingDrive>> {
    if let Some(profile) = profile {
        return Ok(missing_drive(profile, facts, home));
    }
    for name in Profile::list()? {
        let missing = missing_drive(&Profile::open(&name)?, facts, home);
        if missing.is_some() {
            return Ok(missing);
        }
    }
    Ok(None)
}

/// Checks the machine for everything agents need; returns whether the core parts are ready.
/// With `profile`, it also checks the Rust toolchain of its folders whose checks run Cargo,
/// uses its self-hosted relays and lookup, asks GitHub about its linked repositories, and shows
/// each one's GitHub event subscription (see [`github_events_lines`]). It
/// checks what the built-in MCP servers the profiles offer need, the Dev Box server's installs
/// too (see [`built_in_mcp_lines`]), says for each profile whether this machine is
/// company-managed and its Dev Box (see [`machine_lines`]), says of `profile`, else of each
/// profile, how its GitHub CLI accounts are read (see [`gh_account_lines`]), and checks its
/// work folders for this OS (see [`work_folder_lines`]). It says of each tool a model's shell
/// needs whether it answers in the sandbox (see [`crate::tool_check`]), and of `profile`'s
/// project folders which versions they ask for (see [`project_version_lines`]).
/// One line says that the work drive isn't mounted, in place of the tools it took away
/// (see [`missing_drive`]).
pub async fn doctor(bridge: &Path, profile: Option<&str>) -> Result<bool> {
    let profile = match profile {
        Some(name) if Profile::list()?.iter().any(|p| p == name) => Some(Profile::open(name)?),
        Some(name) => bail!("no profile '{name}'"),
        None => None,
    };
    println!(
        "proofkin {} (data: {})",
        env!("CARGO_PKG_VERSION"),
        data_root()?.display()
    );
    let mut ready = true;
    let home = std::path::absolute(data_root()?).context("resolving the Proofkin home")?;
    let facts = crate::work_folders::SystemFacts;
    let missing = missing_work_drive(profile.as_ref(), &facts, &home)?;
    let missing = missing.as_ref();
    if let Some(missing) = missing {
        ready = report(false, "work drive", missing.to_string());
    }

    ready &= match find_copilot_cli() {
        Ok(cli) => {
            let version =
                tool_version(&cli, "--version").unwrap_or_else(|| cli.display().to_string());
            let version = version.trim_end_matches('.');
            // It updates itself, and COPILOT_CLI_PATH may pin an old one: its protocol, not
            // its version, decides whether it (or another one here) can be used.
            match crate::llm::copilot::check_cli().await {
                Ok(check) => report(true, "copilot CLI", format!("{version}: {check}")),
                Err(e) => report(false, "copilot CLI", format!("{version}: {e:#}")),
            }
        }
        Err(_) => report(
            false,
            "copilot CLI",
            "install: winget install GitHub.Copilot  (or npm install -g @github/copilot)",
        ),
    };
    match on_path("gh").and_then(|gh| tool_version(&gh, "--version")) {
        Some(v) => report(true, "gh CLI (accounts)", v),
        None => report(
            false,
            "gh CLI (accounts)",
            "optional; easiest Copilot sign-in: winget install GitHub.cli, then gh auth login",
        ),
    };
    let node = on_path("node");
    let node_on_drive =
        node.is_none() && missing.is_some_and(|missing| missing.explains_program("node"));
    let node = node.and_then(|node| tool_version(&node, "--version"));
    match &node {
        Some(v) => report(true, "node (claude/codex)", v),
        None if node_on_drive => false,
        None => report(
            false,
            "node (claude/codex)",
            "optional; for claude/codex: install Node.js 18+, then proofkin setup",
        ),
    };
    // Whether a model's sandboxed shell can link Rust code here, to build and run tests.
    #[cfg(windows)]
    {
        use crate::llm::policy::{BuildTools, RustToolchain, home_secret_paths};
        let mut denied = home_secret_paths();
        denied.extend(RustToolchain::from_env().cargo_credentials());
        println!("{}", model_linking_line(&BuildTools::from_env(), &denied).1);
    }
    // Whether Cargo can start in a model's sandboxed shell where a toolchain home is a link,
    // such as a junction into a Dev Drive (#3343). Only Rust steps need it.
    for line in toolchain_home_lines(crate::llm::policy::RustToolchain::links_from_env()) {
        println!("{line}");
    }
    // The built-in MCP servers: Azure Data Explorer's npx, the Azure sign-in, and the installs
    // of the Dev Box server (#886).
    let npx = on_path("npx").and_then(|npx| tool_version(&npx, "--version"));
    let account = match on_path("az") {
        Some(az) => AzAccount::check(&az).await,
        None => AzAccount::NoCli,
    };
    let offered = offered_presets();
    let built_in = built_in_mcp_lines(
        &offered,
        node.as_deref(),
        node_on_drive,
        npx.as_deref(),
        &account,
        Install::of,
    );
    for line in built_in.await {
        println!("{line}");
    }
    if !node_on_drive {
        ready &= e2e_ready(profile.as_ref());
    }
    let bridge_ok = bridge.is_file()
        && bridge
            .parent()
            .is_some_and(|d| d.join("node_modules").is_dir());
    report(
        bridge_ok,
        "bridge (claude/codex)",
        if bridge_ok {
            bridge.display().to_string()
        } else {
            "optional; run: proofkin setup".into()
        },
    );

    let services = profile
        .as_ref()
        .map(Profile::network_services)
        .unwrap_or_default();
    report(true, "network services", services.describe());
    let mut config = AgentConfig::new("doctor", iroh::SecretKey::generate());
    config.bind = None;
    config.services = services.clone();
    let relay = match Agent::bind(config).await {
        Ok((agent, _events)) if services.has_relays() => {
            let online = agent.online(Duration::from_secs(15)).await;
            let relay = agent.addr().relay_urls().next().map(|u| u.to_string());
            agent.shutdown().await;
            Some(relay.filter(|_| online))
        }
        Ok((agent, _events)) => {
            agent.shutdown().await;
            None
        }
        Err(_) => Some(None),
    };
    let allow = if services.is_empty() {
        "*.iroh.link".to_owned()
    } else {
        services.relays.join(", ")
    };
    ready &= match relay {
        Some(Some(url)) => report(true, "internet relay", format!("reachable ({url})")),
        Some(None) => report(
            false,
            "internet relay",
            format!(
                "not reachable: allow outbound HTTPS to {allow} (and UDP), or use --network local"
            ),
        ),
        None => report(
            true,
            "internet relay",
            "none: the profile's network names no relay, so peers connect directly",
        ),
    };

    let profiles = Profile::list()?;
    if profiles.is_empty() {
        println!("  no profiles yet; start your agent with: proofkin --name <you> --ui");
    }
    // Each profile's work folders, unless one is named: then only its own, with its checks.
    let every_profile = profile.is_none();
    let mut work_folders_of = Vec::new();
    // Whether this machine is company-managed, as the agents of its profiles find it out
    // (#2311): found out once for them all.
    let probe = crate::device::probe_command();
    let detected = if profiles.is_empty() {
        Ok(crate::device::Management::Unknown)
    } else {
        crate::device::detect().await
    };
    let (gh, mut gh_said) = (GhCli::new(), BTreeMap::new());
    for name in profiles {
        let check_peers = profile.as_ref().is_none_or(|p| p.name == name);
        let profile = Profile::open(&name)?;
        let signed: Vec<String> = [Provider::Copilot, Provider::Claude, Provider::Codex]
            .into_iter()
            .filter(|p| profile.is_configured(*p))
            .map(|p| p.to_string())
            .collect();
        let peers = profile.trust().map(|t| t.peers.len()).unwrap_or(0);
        println!(
            "  profile {name:<14} providers: [{}], allowlisted peers: {peers}, secrets: {}",
            signed.join(", "),
            SecretStore::for_profile(&profile).describe()
        );
        println!(
            "  workiq  {name:<14} {}",
            crate::workiq::account::describe(&profile)
        );
        for line in machine_lines(&profile, &detected, probe.as_deref()) {
            println!("{line}");
        }
        if check_peers {
            for line in gh_account_lines(&profile, &gh, &mut gh_said).await {
                println!("{line}");
            }
        }
        if check_peers && profile.is_running() {
            match Agent::request_running_machines(&profile).await {
                Ok(report) => {
                    for line in peer_rust_lines(&report) {
                        println!("{line}");
                    }
                }
                Err(e) => println!("  could not check {name}'s peers' Rust versions: {e:#}"),
            }
        }
        if every_profile {
            work_folders_of.push(profile);
        }
    }
    for profile in &work_folders_of {
        for line in work_folder_lines(profile, &facts, &home) {
            println!("{line}");
        }
    }
    println!("  Tools a model's shell needs, as they answer in its sandbox:");
    let (lines, has_tools) = crate::tool_check::doctor_lines(missing).await;
    for line in lines {
        println!("{line}");
    }
    ready &= has_tools;
    if let Some(profile) = &profile {
        let mut toolchains = BTreeMap::new();
        let rustc = on_path("rustc");
        let on_drive =
            missing.is_some_and(|missing| rust_on_drive(missing, rustc.as_deref(), &SystemRust));
        if !on_drive {
            println!(
                "  Rust toolchains of profile {}'s folders, as rustup picks them in this shell:",
                profile.name
            );
            let (rust_ready, found) = rust_toolchains_ready(profile, &SystemRust)?;
            ready &= rust_ready;
            toolchains = found;
        }
        println!(
            "  Tools of profile {}'s folders' checks, as this shell's PATH finds them:",
            profile.name
        );
        let path = std::env::var_os("PATH").unwrap_or_default();
        let (tools_ready, tools) =
            check_tools_ready(profile, &path, missing, |line| println!("{line}"))?;
        ready &= tools_ready;
        // What a missing drive hides says nothing of the folders' fit.
        if missing.is_none() {
            keep_tools(profile, toolchains, tools);
        }
        println!(
            "  Versions the project folders of profile {} ask for, and whether this machine's \
             own fit:",
            profile.name
        );
        for line in project_version_lines(profile, &path, missing)? {
            println!("{line}");
        }
        println!(
            "  Git hook setups of profile {}'s folders (steps' commits don't run them), and the \
             hook tools this machine lacks:",
            profile.name
        );
        for line in hook_setup_lines(profile, missing)? {
            println!("{line}");
        }
        for line in work_folder_lines(profile, &facts, &home) {
            println!("{line}");
        }
        println!(
            "  GitHub's answers about profile {}'s linked repositories:",
            profile.name
        );
        ready &= github_policy_ready(profile).await?;
        println!(
            "  GitHub event subscriptions of profile {}'s linked repositories:",
            profile.name
        );
        for line in github_events_lines(profile).await? {
            println!("{line}");
        }
    }
    println!(
        "{}",
        if ready {
            "Ready."
        } else {
            "Fix the MISS items marked above that you need."
        }
    );
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_tools::tests::fake_path;
    use crate::gh_auth::expiring_gh::ExpiringGh;
    use crate::llm::policy::{RustToolchain, tests::link_dir};
    use crate::repo_account::{Connected, RepoAccounts, RepoRef};

    /// What `proofkin setup` says of the tools on `fixture`'s machine.
    async fn said(fixture: &crate::brought_tools::missing::tests::Fixture, bring: bool) -> String {
        let said = std::cell::RefCell::new(Vec::new());
        let say = |line| said.borrow_mut().push(line);
        bring_tools(&fixture.machine(true), bring, say).await;
        said.into_inner().join("\n")
    }

    #[tokio::test]
    async fn setup_brings_what_is_missing_and_says_its_size_or_why_not() {
        use crate::brought_tools::missing::tests::Fixture;
        use crate::llm::policy::tools::{NODE, POWERSHELL};
        // Its server doesn't have Node.js.
        let fixture = Fixture::new(false).await;
        let off = said(&fixture, false).await;
        assert_eq!(fixture.server.asked(), 0, "--no-tools downloads nothing");
        for tool in [&POWERSHELL, &NODE] {
            let missing = format!("{} is missing. What helps: {}", tool.name, tool.help);
            assert!(off.contains(&missing), "{off}");
        }

        let on = said(&fixture, true).await;
        let version = POWERSHELL.brought.unwrap().version;
        assert!(
            on.contains(&format!("brought PowerShell 7 ({version}): 8 B in ")),
            "{on}"
        );
        assert!(on.contains("could not bring node"), "{on}");
        assert!(on.contains("404") && on.contains(NODE.help), "{on}");
    }

    /// #4822: an installed bridge has every module its files import.
    #[test]
    fn setup_installs_every_module_the_bridge_imports() {
        let import = regex::Regex::new(r#"from "\./([^"]+)""#).unwrap();
        let mut imports = 0;
        for (name, text) in BRIDGE_FILES {
            for found in import.captures_iter(text) {
                let module = &found[1];
                let installed = BRIDGE_FILES.iter().any(|(file, _)| *file == module);
                assert!(installed, "{name} imports {module}, which setup leaves out");
                imports += 1;
            }
        }
        assert!(imports > 0, "the bridge imports its modules");
    }

    /// Issue #4634: for information, never a failure.
    #[tokio::test]
    async fn doctor_says_a_gh_account_is_read_fresh_and_its_expiry_only_as_github_gives_it() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", Some(3600));
        let (program, prefix) = fake.command();
        let gh = GhCli::with_program(program, prefix).with_locks(fake.locks());
        let mut boss = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        boss.save().unwrap();
        let lines =
            async |profile: &Profile| gh_account_lines(profile, &gh, &mut BTreeMap::new()).await;
        assert_eq!(lines(&boss).await, [""; 0], "no gh account");

        boss.config.github = Some(GithubAuth::Gh {
            user: "octo".into(),
            host: "github.com".into(),
        });
        boss.config.copilot = Some(CopilotAuth::Gh {
            user: "octo".into(),
            host: "github.com".into(),
        });
        boss.save().unwrap();
        let read = "  gh      boss           octo on github.com: this agent reads the token from \
                    gh each time it uses it, so a new one needs no restart";
        let new_ones = |said: &str| {
            format!(
                "  gh      boss           expiring_credentials is {said} (it says nothing of the \
                 ones gh has)"
            )
        };
        let enabled =
            new_ones("enabled: new gh sign-ins on this machine expire and are renewed by gh");
        // 08:00 and an hour.
        let expires = format!("{read}; the token it gives now expires 2027-01-15 09:00:00 UTC");
        assert_eq!(lines(&boss).await, [expires.clone(), enabled.clone()]);

        // The setting alone doesn't make the token one that expires.
        fake.set("sends_expiry", false.into());
        assert_eq!(lines(&boss).await, [read.to_owned(), enabled.clone()]);
        // Nor does it make one that expires last.
        fake.set("sends_expiry", true.into());
        fake.set("expiring_credentials", "disabled".into());
        let disabled = new_ones("disabled: new gh sign-ins on this machine don't expire");
        assert_eq!(lines(&boss).await, [expires.clone(), disabled]);
        // An older gh doesn't know the setting.
        fake.set("expiring_credentials", serde_json::Value::Null);
        assert_eq!(lines(&boss).await, [expires]);

        // A connected repository's account, which gh can't renew: its reason, without a token.
        fake.sign_in("github.com", "alice", Some(3600));
        fake.refuse("github.com", "alice");
        fake.pass(3600);
        let accounts = RepoAccounts {
            accounts: vec![Connected {
                repo: RepoRef::parse("acme/app").unwrap(),
                account: RepoAccount::GhAuth {
                    user: "alice".into(),
                },
            }],
        };
        let kept = serde_json::to_string(&accounts).unwrap();
        std::fs::write(RepoAccounts::path(&boss.dir), kept).unwrap();
        let said = lines(&boss).await;
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[0].contains("alice on github.com: this agent reads the token from gh each time")
                && said[0].contains("it gives none now: no GitHub CLI token for alice")
                && !said[0].contains(&fake.kept_token("github.com", "alice")),
            "{said:?}"
        );
        assert_eq!(fake.report().no_refresh, 0);
    }

    #[test]
    fn doctor_shows_the_copilot_environment_for_each_linked_toolchain_home() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::work_folders::plain(&dir.path().canonicalize().unwrap());
        let cargo = root.join("cargo");
        let rustup = root.join("rustup");
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        std::fs::create_dir(&rustup).unwrap();
        let default = root.join(".cargo");
        let configured = root.join("custom-rustup");
        link_dir(&cargo, &default);
        link_dir(&rustup, &configured);
        let lines = toolchain_home_lines(RustToolchain::home_links(
            None,
            Some(configured.as_os_str()),
            Some(&root),
            &[],
        ));
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (line, link) in lines.iter().zip([default, configured]) {
            assert!(line.trim_start().starts_with("OK"), "{line}");
            assert!(line.contains("toolchain home"), "{line}");
            assert!(line.contains("Copilot CLI starts with"), "{line}");
            for text in [
                format!("({}) is a link", link.display()),
                format!("CARGO_HOME={}", cargo.display()),
                format!("RUSTUP_HOME={}", rustup.display()),
                format!("{} first on PATH", cargo.join("bin").display()),
            ] {
                assert!(line.contains(&text), "{line}");
            }
        }
    }

    #[test]
    fn doctor_warns_of_a_missing_toolchain_target_instead_of_reporting_a_redirect() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("gone");
        std::fs::create_dir(&target).unwrap();
        link_dir(&target, &dir.path().join(".rustup"));
        std::fs::remove_dir(target).unwrap();
        let links = RustToolchain::home_links(None, None, Some(dir.path()), &[]);
        let lines = toolchain_home_lines(links);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let line = &lines[0];
        assert!(line.contains("MISS toolchain home"), "{line}");
        for text in [".rustup", "gone", "missing", "RUSTUP_HOME"] {
            assert!(line.contains(text), "{line}");
        }
        assert!(!line.contains("Copilot CLI starts"), "{line}");
    }

    #[cfg(unix)]
    #[test]
    fn doctor_distinguishes_an_unreadable_toolchain_link_from_a_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(".cargo");
        link_dir(&link, &link);
        let links = RustToolchain::home_links(None, None, Some(dir.path()), &[]);
        let lines = toolchain_home_lines(links);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let line = &lines[0];
        assert!(line.contains("MISS toolchain home"), "{line}");
        assert!(line.contains("can't be read"), "{line}");
        assert!(line.contains("sandbox can't reach"), "{line}");
        assert!(!line.contains("missing"), "{line}");
    }

    #[test]
    fn doctor_omits_unlinked_toolchain_homes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let cargo = root.join("custom-cargo");
        std::fs::create_dir(&cargo).unwrap();
        std::fs::create_dir(root.join(".rustup")).unwrap();
        let lines = toolchain_home_lines(RustToolchain::home_links(
            Some(cargo.as_os_str()),
            None,
            Some(&root),
            &[],
        ));
        assert!(lines.is_empty(), "{lines:?}");
    }

    /// #2522: `proofkin doctor --profile` has a row for each linked repository's GitHub event
    /// subscription, and each other one the running agent holds. OK while it listens, with
    /// since when and the events heard; OK while it looks for its host (GHE.com, Azure Repos),
    /// while it reconnects, or while no part needs it or the agent isn't running; MISS, with the
    /// fix, while gh has no webhook extension (`gh extension install cli/gh-webhook`) or the
    /// account may not manage the repository's webhooks.
    #[test]
    fn doctor_shows_each_linked_repositorys_event_subscription_or_why_it_looks() {
        use crate::github_events::{RepoStatus, Status, Why, linked};
        let heard = BTreeMap::from([
            ("check_suite".to_owned(), 3),
            ("pull_request".to_owned(), 1),
        ]);
        let since = 1_765_800_000;
        let app = RepoStatus::new(
            "github.com/acme/app".to_owned(),
            Status::Listening { since, heard },
            2,
            1,
        );
        let ended = RepoStatus::new(
            "github.com/acme/held".to_owned(),
            Status::Looking {
                why: Why::Disconnected,
                detail: Some("gh webhook forward ended".to_owned()),
            },
            1,
            1,
        );
        let held = RepoStatus::new(
            "github.com/acme/new".to_owned(),
            Status::Looking {
                why: Why::NotStarted,
                detail: None,
            },
            1,
            0,
        );
        let linked_repos = [
            "acme/app",
            "acme/lib",
            "octo.ghe.com/acme/app",
            "dev.azure.com/org/proj/repo",
        ];
        let rows = linked(
            linked_repos.map(str::to_owned),
            &[app, ended.clone(), held.clone()],
        );
        let names: Vec<&str> = rows.iter().map(|row| row.repo.as_str()).collect();
        assert_eq!(
            names,
            [
                "dev.azure.com/org/proj/repo",
                "github.com/acme/app",
                "github.com/acme/held",
                "github.com/acme/lib",
                "github.com/acme/new",
                "octo.ghe.com/acme/app",
            ]
        );
        let line = github_events_line;
        assert_eq!(
            line(&rows[1]),
            report_line(
                true,
                "events github.com/acme/app",
                "listening since 2025-12-15 12:00:00 UTC; heard check_suite 3, pull_request 1",
            )
        );
        assert_eq!(
            line(&rows[0]),
            report_line(
                true,
                "events dev.azure.com/org/proj/repo",
                "looks every 60 s instead: it's on Azure Repos, which has no gh webhook forward",
            )
        );
        assert_eq!(
            line(&rows[5]),
            report_line(
                true,
                "events octo.ghe.com/acme/app",
                "looks every 60 s instead: gh webhook forward works only on github.com, not \
                 GitHub Enterprise",
            )
        );
        assert_eq!(
            line(&ended),
            report_line(
                true,
                "events github.com/acme/held",
                "looks every 60 s instead: its subscription ended, and it connects again soon \
                 (gh webhook forward ended)",
            )
        );

        let lib = rows[3].clone();
        let what = "events github.com/acme/lib";
        assert_eq!(
            line(&github_events_row(lib.clone(), true, &Ok(false), None)),
            report_line(
                false,
                what,
                "looks every 60 s instead: gh has no webhook extension; run: gh extension \
                 install cli/gh-webhook",
            )
        );
        assert_eq!(
            line(&github_events_row(
                lib.clone(),
                true,
                &Ok(true),
                Some(Ok(false))
            )),
            report_line(
                false,
                what,
                "looks every 60 s instead: the repository's account may not manage its \
                 webhooks (ask an admin of the repository to make its account an admin, or \
                 connect it with an account that is one)",
            )
        );
        assert_eq!(
            line(&github_events_row(
                lib.clone(),
                true,
                &Ok(true),
                Some(Ok(true))
            )),
            report_line(
                true,
                what,
                "looks every 60 s instead: its subscription hasn't started (no plan, follow or \
                 Inbox source needs it now; it listens once one does)",
            )
        );
        assert_eq!(
            line(&github_events_row(
                lib.clone(),
                false,
                &Ok(true),
                Some(Ok(true))
            )),
            report_line(
                true,
                what,
                "looks every 60 s instead: its subscription hasn't started (the agent isn't \
                 running; it listens once a plan, a follow or the Inbox needs it)",
            )
        );
        let unread = github_events_row(lib, true, &Ok(true), Some(Err("HTTP 502".to_owned())));
        assert!(
            line(&unread)
                .contains("(couldn't read whether its account may manage its webhooks: HTTP 502)")
        );
        assert_eq!(
            github_events_row(held.clone(), true, &Ok(true), None),
            held,
            "a subscription the agent holds that hasn't started stays as the agent says"
        );
        let no_gh = Err("gh isn't installed, so gh webhook forward can't run".to_owned());
        assert!(
            line(&github_events_row(held, true, &no_gh, None)).contains(
                "(couldn't tell whether gh has its webhook extension: gh isn't installed"
            )
        );
    }
    /// #1205: `proofkin doctor --profile` says, for each linked repository, GitHub's SAML
    /// single sign-on refusal with the link that authorizes the token, its IP allow list
    /// refusal, and the enterprise boundary, in words with what to do; and marks them MISS.
    #[tokio::test]
    async fn doctor_says_sso_ip_allow_list_and_enterprise_boundary_refusals_of_linked_repositories()
    {
        use crate::github_policy::tests::{
            FakeGithub, IP_MESSAGE, SSO_HEADER, SSO_MESSAGE, allowed, refused, repo,
        };
        let github = FakeGithub(
            [
                ("acme/app", allowed("internal", true)),
                (
                    "acme/sso",
                    refused("403 Forbidden", SSO_HEADER, SSO_MESSAGE),
                ),
                ("acme/ip", refused("403 Forbidden", "", IP_MESSAGE)),
                ("oss/lib", allowed("public", false)),
            ]
            .into_iter()
            .map(|(slug, answer)| (slug.to_owned(), answer))
            .collect(),
        );
        let repos = ["acme/app", "acme/sso", "acme/ip", "oss/lib"].map(repo);

        let (ready, lines) = github_policy_lines(&repos, "mona_acme", &github).await;
        assert!(!ready);
        assert_eq!(
            lines[0],
            "  OK   github app             mona_acme can push to acme/app; no single sign-on, IP \
             allow list or enterprise refusal"
        );
        assert!(
            lines[1].starts_with(
                "  MISS github sso (SAML single sign-on) GitHub refused: the organization \
                 requires SAML single sign-on"
            ),
            "{}",
            lines[1]
        );
        assert!(
            lines[1].ends_with(
                "Open https://github.com/orgs/acme/sso?authorization_request=A1B2C3 signed in \
                 as the account, authorize the token, then try again"
            ),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].starts_with(
                "  MISS github ip (IP allow list) GitHub refused: the acme organization has an \
                 IP allow list, and this machine's address (203.0.113.9) isn't on it. Run the \
                 agent on a network it allows"
            ),
            "{}",
            lines[2]
        );
        assert!(
            lines[3].starts_with(
                "  MISS github lib (enterprise boundary) GitHub refused: the account is an \
                 Enterprise Managed User, which can't contribute to repositories outside its \
                 enterprise. Link a repository inside the enterprise"
            ),
            "{}",
            lines[3]
        );

        let (ready, _) = github_policy_lines(&repos[..1], "mona_acme", &github).await;
        assert!(ready);
    }

    /// A fake GitHub for doctor's signed-commit check: REST answers by endpoint; any other
    /// branch isn't protected.
    struct Rules(BTreeMap<String, serde_json::Value>);

    #[async_trait::async_trait]
    impl crate::pulls::approvals::Hub for Rules {
        async fn get(&self, endpoint: &str) -> Result<serde_json::Value> {
            match self.0.get(endpoint) {
                Some(answer) => Ok(answer.clone()),
                None => bail!("GET {endpoint}: Branch not protected (HTTP 404)"),
            }
        }

        async fn graphql(
            &self,
            _query: &str,
            _variables: serde_json::Value,
        ) -> Result<crate::tracker::Reply> {
            bail!("no GraphQL here")
        }

        async fn post(&self, _endpoint: &str, _body: serde_json::Value) -> Result<()> {
            bail!("no posts here")
        }
    }

    /// #1208: `proofkin doctor --profile` warns (MISS) when a linked repository's base
    /// branch requires signed commits and git isn't set to sign in its clone, says OK when
    /// it is, and says nothing of a repository that doesn't require them.
    #[tokio::test]
    async fn doctor_warns_when_rules_require_signed_commits_and_git_doesnt_sign() {
        use crate::github_policy::tests::repo;
        let dir = tempfile::tempdir().unwrap();
        let git = |path: &Path, args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        let clone = |name: &str, sign: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            git(&path, &["init", "-q"]);
            git(&path, &["config", "commit.gpgsign", sign]);
            path
        };
        let mut repos = ["acme/app", "acme/signed", "oss/lib"].map(repo);
        repos[0].path = clone("app", "false");
        repos[1].path = clone("signed", "true");
        repos[2].path = clone("lib", "false");
        let required = serde_json::json!([{"type": "required_signatures"}]);
        let hub = Rules(BTreeMap::from([
            (
                "repos/acme/app/rules/branches/main".to_owned(),
                required.clone(),
            ),
            ("repos/acme/signed/rules/branches/main".to_owned(), required),
            (
                "repos/oss/lib/rules/branches/main".to_owned(),
                serde_json::json!([]),
            ),
        ]));

        let (ready, lines) = signing_lines(&repos, &hub).await;
        assert!(!ready);
        assert_eq!(
            lines,
            [
                "  MISS github app (signed commits) acme/app's rules require signed commits on \
                 main, and git isn't set to sign in its clone, so GitHub would refuse its pull \
                 requests' commits: set commit.gpgsign=true with your GPG key, or \
                 gpg.format=ssh with user.signingkey",
                "  OK   github signed (signed commits) acme/signed's rules require signed \
                 commits on main, and git signs them in its clone",
            ]
        );
        let (ready, _) = signing_lines(&repos[1..], &hub).await;
        assert!(ready);
    }

    /// #1893: `proofkin doctor --profile` reads each linked GitHub repository's merge rules from
    /// the rulesets and branch protection it reads for signed commits, says so, and keeps them
    /// for `proofkin repo show`; an Azure Repos repository isn't asked of GitHub.
    #[tokio::test]
    async fn doctor_keeps_each_github_repositorys_merge_rules_for_the_fit_report() {
        use crate::github_policy::tests::repo;
        let dir = tempfile::tempdir().unwrap();
        let mut azure = repo("acme/app/app");
        azure.host = "dev.azure.com".into();
        let repos = [repo("acme/shop"), azure];
        let hub = Rules(BTreeMap::from([(
            "repos/acme/shop/rules/branches/main".to_owned(),
            serde_json::json!([{"type": "pull_request", "parameters": {
                "required_approving_review_count": 2,
            }}]),
        )]));

        let lines = merge_rules_lines(dir.path(), &repos, &hub).await;
        assert_eq!(
            lines,
            [
                "  OK   github shop (merge rules) read acme/shop's rules on main: proofkin repo \
                 show shop says what a merge waits for"
            ]
        );
        let kept = crate::repo_fit::Saved::load(dir.path()).unwrap();
        let rules = &kept.rules["github.com/acme/shop"];
        assert_eq!((rules.reviewers, rules.branch.as_str()), (2, "main"));
        assert_eq!(kept.rules.len(), 1, "{kept:?}");
    }

    /// #1893: Doctor asks GitHub for each repository's rulesets and branch protection once: its
    /// signed-commit check and the merge rules it keeps for the fit report read the same
    /// answers, an error ("Branch not protected") as GitHub gave it.
    #[tokio::test]
    async fn doctor_reads_each_branchs_rules_once_for_signed_commits_and_the_fit_report() {
        use crate::github_policy::tests::repo;
        struct Counted(Rules, std::sync::Mutex<Vec<String>>);

        #[async_trait::async_trait]
        impl crate::pulls::approvals::Hub for Counted {
            async fn get(&self, endpoint: &str) -> Result<serde_json::Value> {
                self.1.lock().unwrap().push(endpoint.to_owned());
                self.0.get(endpoint).await
            }

            async fn graphql(
                &self,
                query: &str,
                variables: serde_json::Value,
            ) -> Result<crate::tracker::Reply> {
                self.0.graphql(query, variables).await
            }

            async fn post(&self, endpoint: &str, body: serde_json::Value) -> Result<()> {
                self.0.post(endpoint, body).await
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let repos = [repo("acme/shop")];
        let hub = Counted(
            Rules(BTreeMap::from([(
                "repos/acme/shop/rules/branches/main".to_owned(),
                serde_json::json!([{"type": "pull_request", "parameters": {
                    "required_approving_review_count": 2,
                }}]),
            )])),
            std::sync::Mutex::default(),
        );
        let once = ReadOnce::new(&hub);

        let (ready, _) = signing_lines(&repos, &once).await;
        assert!(ready);
        let lines = merge_rules_lines(dir.path(), &repos, &once).await;
        assert!(
            lines[0].starts_with("  OK   github shop (merge rules)"),
            "{lines:?}"
        );
        assert_eq!(
            *hub.1.lock().unwrap(),
            [
                "repos/acme/shop/rules/branches/main",
                "repos/acme/shop/branches/main/protection",
            ]
        );
        let kept = crate::repo_fit::Saved::load(dir.path()).unwrap();
        let rules = &kept.rules["github.com/acme/shop"];
        assert_eq!(rules.reviewers, 2);
        assert!(rules.unreadable.is_empty(), "{rules:?}");
    }

    /// #2311, #886: doctor says, for each profile, whether this machine is company-managed as
    /// its agent tells its bosses, and how it knows it: as dsregcmd /status (profiles status
    /// -type enrollment on macOS) says, as its owner set it, which wins both ways, or that it is
    /// unknown, why and how to set it; then the Dev Box its owner set, or that none is and how to
    /// set it. A digital worker goes by its owner's settings where it sets none. No command runs:
    /// the test gives what finding out gave.
    #[test]
    fn doctor_shows_device_and_devbox() {
        use crate::device::{DevBox, Management};
        let home = tempfile::tempdir().unwrap();
        let alice = Profile::open_in(home.path(), "alice").unwrap();
        alice.save().unwrap();
        let worker = alice.create_digital_worker("builder", None).unwrap();
        let lines = |profile: &Profile, detected: Result<Management>, probe: Option<&str>| {
            machine_lines(&profile.reload().unwrap(), &detected, probe)
        };
        let dsregcmd = Some("dsregcmd /status");
        let stays_off = "work repositories and Microsoft 365 content stay off it";

        // Found on the machine: by dsregcmd on Windows, by profiles on macOS.
        assert_eq!(
            lines(&alice, Ok(Management::Managed), dsregcmd),
            [
                "  device  alice          managed, as dsregcmd /status says",
                "  devbox  alice          none set; to name the Microsoft Dev Box this machine \
                 is: proofkin agent devbox --dev-center NAME --project NAME --name NAME \
                 --profile alice",
            ]
        );
        let profiles = Some("profiles status -type enrollment");
        assert_eq!(
            lines(&alice, Ok(Management::Personal), profiles)[0],
            format!(
                "  device  alice          personal, as profiles status -type enrollment says: \
                 {stays_off}"
            )
        );
        // Unknown: why, and how to set it.
        let set_it = "until you set it: proofkin agent device managed|personal --profile alice";
        let late = "dsregcmd /status didn't answer within 10 s";
        for (detected, probe, why) in [
            (
                Ok(Management::Unknown),
                dsregcmd,
                "dsregcmd /status says nothing it can read",
            ),
            (
                Ok(Management::Unknown),
                None,
                "the agent finds it out only on Windows and macOS",
            ),
            (Err(anyhow::anyhow!("{late}")), dsregcmd, late),
        ] {
            assert_eq!(
                lines(&alice, detected, probe)[0],
                format!("  device  alice          unknown: {why}; {stays_off} {set_it}")
            );
        }

        // The owner's setting wins, both ways, with what the machine says beside it; the Dev
        // Box is theirs to set.
        alice.set_device(Some(Management::Personal)).unwrap();
        let devbox = DevBox::new("contoso-dc", "proofkin", "alice-box-1").unwrap();
        alice.set_devbox(Some(devbox)).unwrap();
        let named = "alice-box-1 in project proofkin of dev center contoso-dc, as you set it";
        assert_eq!(
            lines(&alice, Ok(Management::Managed), dsregcmd),
            [
                format!(
                    "  device  alice          personal, as you set it (dsregcmd /status says \
                     managed): {stays_off}"
                ),
                format!("  devbox  alice          {named}"),
            ]
        );
        alice.set_device(Some(Management::Managed)).unwrap();
        assert_eq!(
            lines(&alice, Ok(Management::Unknown), None)[0],
            "  device  alice          managed, as you set it (the agent finds it out only on \
             Windows and macOS)"
        );
        // A digital worker on the machine goes by its owner's settings.
        assert_eq!(
            lines(&worker, Ok(Management::Personal), dsregcmd),
            [
                "  device  builder        managed, as you set it (dsregcmd /status says \
                 personal)"
                    .to_owned(),
                format!("  devbox  builder        {named}"),
            ]
        );
    }

    /// #886: doctor checks the built-in Microsoft Dev Box MCP server with the check its install
    /// gets before a task uses it: for each version the profiles' servers run, with those
    /// servers, that Node.js 18 or later runs it, that it is installed in Proofkin's own folder
    /// and that its server lists the tools of the tested version (tools/list). Other tools, a
    /// broken or missing install and no node are MISS, and doctor changes nothing. With none
    /// offered, whether node can run one is optional. A Dev Box server needs the Azure sign-in,
    /// not Azure Data Explorer's npx.
    #[tokio::test]
    async fn doctor_checks_devbox_install() {
        use crate::mcp_preset::devbox::Npm;
        use crate::mcp_preset::{DEVBOX_LISTED, DEVBOX_VERSION};
        // The fake npm (tests/fixtures/fake_npm.cjs), which installs the fake server.
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("npm");
        std::fs::create_dir(&fake).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures");
        for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
            std::fs::copy(fixtures.join(file), fake.join(file)).unwrap();
        }
        let npm = Npm::with_program("node", vec![fake.join("fake_npm.cjs").into()]);
        let npm_runs = || {
            let calls = std::fs::read_to_string(fake.join("calls.jsonl")).unwrap_or_default();
            calls.lines().count()
        };
        let home = dir.path().join("home");
        let tested = Install::in_home(&home, DEVBOX_VERSION).unwrap();
        tested.ensure(&npm).await.unwrap();
        let checked_with = tested.check().await.unwrap().node;
        let devbox = |version| McpPreset::devbox(Some(version)).unwrap();
        let offered = [
            ("alice's app/devbox".to_owned(), devbox(DEVBOX_VERSION)),
            ("bob's ops/boxes".to_owned(), devbox(DEVBOX_VERSION)),
            ("alice's web/next".to_owned(), devbox("0.0.4-beta.1")),
        ];
        let doctor = async |offered: &[(String, McpPreset)], node: Option<&str>| {
            let install = |version: &str| Install::in_home(&home, version);
            built_in_mcp_lines(offered, node, false, None, &AzAccount::SignedOut, install).await
        };
        let what = "Dev Box MCP server";
        let tested_line = |ok: bool, status: &str| {
            let servers = "alice's app/devbox, bob's ops/boxes";
            let detail = format!("@microsoft/devbox-mcp 0.0.3-alpha.4 ({servers}): {status}");
            report_line(ok, what, &detail)
        };
        let installed = tested.dir().display().to_string();

        // Each version the servers run, checked: installed and listing the tested version's
        // tools, or not installed. Neither is installed now. A Dev Box server needs the Azure
        // sign-in, but not npx.
        let next = Install::in_home(&home, "0.0.4-beta.1").unwrap();
        assert_eq!(
            doctor(&offered[..], Some("v24.19.0")).await,
            [
                report_line(
                    false,
                    "npx (Data Explorer)",
                    "optional; for --azure-data-explorer: npx not found: install Node.js 18 or \
                     later (it comes with npx)",
                ),
                report_line(
                    false,
                    "Azure sign-in",
                    "the Azure CLI isn't signed in: run az login (or sign in with VS Code, Azure \
                     PowerShell or Windows SSO)",
                ),
                tested_line(
                    true,
                    &format!(
                        "installed and checked in {installed} (node {checked_with}; it lists the \
                         tools of 0.0.3-alpha.4)"
                    ),
                ),
                report_line(
                    false,
                    what,
                    &format!(
                        "@microsoft/devbox-mcp 0.0.4-beta.1 (alice's web/next): not installed in \
                         {}: Proofkin installs it with npm before it uses the server",
                        next.dir().display()
                    ),
                ),
            ]
        );
        assert!(!next.dir().exists());

        // Its server lists other tools: MISS, naming them.
        let manifest = tested
            .dir()
            .join("node_modules")
            .join("@microsoft")
            .join("devbox-mcp")
            .join("package.json");
        let saved = std::fs::read_to_string(&manifest).unwrap();
        let mut changed: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let mut tools: Vec<&str> = DEVBOX_LISTED
            .into_iter()
            .filter(|tool| *tool != "search_doc")
            .collect();
        tools.push("devbox_create");
        changed["fakeTools"] = serde_json::json!(tools);
        std::fs::write(&manifest, changed.to_string()).unwrap();
        let one = &offered[..2];
        assert_eq!(
            doctor(one, None).await[2],
            tested_line(
                false,
                &format!(
                    "installed in {installed}, but its tools aren't those of 0.0.3-alpha.4, the \
                     version Proofkin is tested with (missing: search_doc; new: devbox_create): \
                     tasks don't get the server while it fails its check"
                )
            )
        );
        std::fs::write(&manifest, saved).unwrap();

        // Broken: MISS, and it stays as it is until Proofkin uses the server.
        std::fs::remove_file(tested.script()).unwrap();
        assert_eq!(
            doctor(one, None).await[2],
            tested_line(
                false,
                &format!(
                    "installed in {installed}, but broken (dist/devbox-mcp-server.mjs is \
                     missing): Proofkin installs it again from scratch before it uses the server"
                )
            )
        );
        assert!(!tested.script().exists());

        // Without Node.js 18 or later, it isn't checked: it says what to do.
        let no_node = dir.path().join("no-node");
        let install = |version: &str| Ok(Install::in_home(&home, version)?.with_node(&no_node));
        let lines =
            built_in_mcp_lines(one, None, false, None, &AzAccount::SignedOut, install).await;
        assert_eq!(
            lines[2],
            tested_line(
                false,
                "not checked: node not found: install Node.js 18 or later"
            )
        );

        // With none offered, it is optional: whether node can run one.
        assert_eq!(
            doctor(&[], Some("v16.20.0")).await[2],
            report_line(
                false,
                what,
                "optional; for --devbox: node v16.20.0 is too old: install Node.js 18 or later"
            )
        );
        assert_eq!(
            doctor(&[], Some("v20.11.1")).await[2],
            report_line(true, what, "none offered; node v20.11.1 can run it")
        );

        // npm ran only for the install above.
        assert_eq!(npm_runs(), 1);
    }

    /// #886: a profile whose owner turned waking a member's Dev Box on runs the Dev Box server of
    /// the tested version, as its agent's Dev Box waker does, though none of its folders offers
    /// one: doctor checks that install, naming the waker, and needs the Azure sign-in the waker
    /// starts Dev Boxes with, rather than call it optional. Turned off again, it doesn't.
    #[tokio::test]
    async fn doctor_checks_the_devbox_wakers_install_and_sign_in() {
        use crate::mcp_preset::DEVBOX_VERSION;
        let dir = tempfile::tempdir().unwrap();
        let boss = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        let id = iroh::SecretKey::generate().public();
        let entry = serde_json::json!({ "name": "belton-devbox", "id": id });
        boss.update_trust(|trust| {
            trust.allow(serde_json::from_value(entry).unwrap());
            Ok(())
        })
        .unwrap();
        assert!(presets_of(&boss).is_empty());
        crate::devbox_wake::set_waking(&boss, "belton-devbox", true).unwrap();
        let waker = (
            "boss's Dev Box waker".to_owned(),
            McpPreset::devbox(None).unwrap(),
        );
        assert_eq!(presets_of(&boss), std::slice::from_ref(&waker));

        let home = dir.path().join("home");
        let install = |version: &str| Install::in_home(&home, version);
        let account = AzAccount::SignedOut;
        let lines = built_in_mcp_lines(&[waker], None, false, None, &account, install).await;
        let installs = Install::in_home(&home, DEVBOX_VERSION).unwrap();
        assert_eq!(
            lines[1..],
            [
                report_line(
                    false,
                    "Azure sign-in",
                    "the Azure CLI isn't signed in: run az login (or sign in with VS Code, Azure \
                     PowerShell or Windows SSO)",
                ),
                report_line(
                    false,
                    "Dev Box MCP server",
                    &format!(
                        "@microsoft/devbox-mcp 0.0.3-alpha.4 (boss's Dev Box waker): not \
                         installed in {}: Proofkin installs it with npm before it uses the server",
                        installs.dir().display()
                    ),
                ),
            ]
        );

        crate::devbox_wake::set_waking(&boss, "belton-devbox", false).unwrap();
        assert!(presets_of(&boss).is_empty());
    }

    /// Issue #1319: on a Windows worker, doctor says whether a model step can link Rust code
    /// in its sandbox, and why not: no linker found, the linker outside the folders the
    /// sandbox grants, or no Windows SDK.
    #[test]
    fn doctor_says_a_model_cant_link_when_no_linker_is_found() {
        use crate::llm::policy::{BuildTools, FoundLinker};
        let (ok, line) = model_linking_line(&BuildTools::default(), &[]);
        assert!(!ok);
        assert!(line.starts_with("  MISS model linking (Rust)"), "{line}");
        for want in [
            "a model step can't link Rust code, so it can't run tests",
            "no MSVC linker (link.exe) was found",
            "install Visual Studio Build Tools with the C++ workload",
        ] {
            assert!(line.contains(want), "{want:?} in {line}");
        }

        let root = tempfile::tempdir().unwrap();
        let vs = root
            .path()
            .join("Microsoft Visual Studio")
            .join("BuildTools");
        let vc = vs.join("VC");
        let (bin, sdk) = (vc.join("bin"), root.path().join("Windows Kits").join("um"));
        let (vc_lib, include) = (vc.join("lib"), vc.join("include"));
        let elsewhere = root.path().join("linker");
        for folder in [&bin, &sdk, &vc_lib, &include, &elsewhere] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let tools = |linker: &Path, lib: &[&Path]| {
            let found = FoundLinker {
                linker: linker.join("link.exe"),
                compiler: Some(linker.join("cl.exe")),
                lib: lib.iter().map(|p| p.to_path_buf()).collect(),
                include: vec![include.clone()],
                ..FoundLinker::default()
            };
            BuildTools::locate(Some(found), None)
        };
        let (ok, line) = model_linking_line(&tools(&elsewhere, &[sdk.as_path()]), &[]);
        assert!(!ok && line.contains("isn't in one"), "{line}");
        let (ok, line) = model_linking_line(&tools(&bin, &[]), &[]);
        assert!(!ok && line.contains("found no Windows SDK"), "{line}");
        let denied = std::slice::from_ref(&vs);
        let (ok, line) = model_linking_line(&tools(&bin, &[sdk.as_path()]), denied);
        assert!(
            !ok && line.contains("isn't in one"),
            "a denied linker: {line}"
        );
        let libs = [vc_lib.as_path(), sdk.as_path()];
        let (ok, line) = model_linking_line(&tools(&bin, &libs), &[]);
        assert!(ok, "{line}");
        assert!(line.starts_with("  OK   model linking (Rust)"), "{line}");
        assert!(
            line.contains("a model step can link and run tests"),
            "{line}"
        );
        assert!(line.contains("no Node.js 18 or later found"), "{line}");
    }

    /// Issue #1524: doctor's model linking line says OK only when the Copilot CLI starts with
    /// the MSVC environment a developer prompt has (PATH, LIB, INCLUDE, LIBPATH and
    /// VCINSTALLDIR) and the sandbox reads the folders it names in Visual Studio and Windows
    /// Kits, `cl.exe`'s too; otherwise it says what is missing: the C compiler, a variable the
    /// CLI wouldn't get, or a folder the sandbox can't read.
    #[test]
    fn doctor_says_what_a_models_shell_misses_of_a_developer_prompts_msvc_environment() {
        use crate::llm::policy::tests::FakeMsvc;
        use crate::llm::policy::{BuildTools, FoundLinker};
        let root = tempfile::tempdir().unwrap();
        let msvc = FakeMsvc::new(root.path());
        let doctor = |found: FoundLinker, denied: &[PathBuf]| {
            model_linking_line(&BuildTools::locate(Some(found), None), denied)
        };
        let (ok, line) = doctor(msvc.found(), &[]);
        assert!(ok, "{line}");
        for want in [
            "OK   model linking (Rust)",
            "its shell gets a developer prompt's PATH, LIB, INCLUDE, LIBPATH and VCINSTALLDIR",
            "cl.exe",
        ] {
            assert!(line.contains(want), "{want:?} in {line}");
        }
        let miss = |found: FoundLinker, denied: &[PathBuf], want: &str| {
            let (ok, line) = doctor(found, denied);
            assert!(!ok, "{line}");
            assert!(line.starts_with("  MISS model linking (Rust)"), "{line}");
            assert!(line.contains(want), "{want:?} in {line}");
        };

        let mut found = msvc.found();
        found.compiler = None;
        miss(found, &[], "no C compiler (cl.exe) was found");
        let mut found = msvc.found();
        found.include.clear();
        miss(found, &[], "the Copilot CLI would start without INCLUDE of");
        // A linker outside Visual C++'s folder: no VCINSTALLDIR, nor its toolset's libraries.
        let mut found = msvc.found();
        found.linker = msvc.sdk_bin.join("link.exe");
        found.compiler = Some(msvc.sdk_bin.join("cl.exe"));
        found.libpath.clear();
        miss(
            found,
            &[],
            "would start without LIBPATH and VCINSTALLDIR of",
        );

        // A credential store in a folder INCLUDE names, and INCLUDE only outside Visual Studio
        // and Windows Kits.
        let um_include = &msvc.sdk_include[1];
        let unread = format!("can't read {}, which INCLUDE names", um_include.display());
        miss(msvc.found(), &[um_include.join(".azure")], &unread);
        let mut found = msvc.found();
        found.include = vec![msvc.elsewhere[2].clone()];
        miss(found, &[], "none of the folders INCLUDE names is in one");
    }

    #[test]
    fn doctor_says_how_to_get_node_and_playwrights_browsers_for_e2e_checks() {
        let home = tempfile::tempdir().unwrap();
        let browsers = home.path().join("ms-playwright");
        let set = |dir: String| {
            move |name: &str| (name == "PLAYWRIGHT_BROWSERS_PATH").then(|| dir.clone())
        };
        assert_eq!(
            playwright_browsers_dir(set(browsers.display().to_string())),
            Some(browsers.clone())
        );
        assert_eq!(playwright_browsers_dir(set("0".into())), None);

        let (ok, said) = e2e_readiness(None, Some(&browsers));
        assert!(!ok);
        assert!(said.contains("install it from nodejs.org"), "{said}");
        let (ok, said) = e2e_readiness(Some("v16.20.0"), Some(&browsers));
        assert!(!ok && said.contains("found v16.20.0"), "{said}");
        let (ok, said) = e2e_readiness(Some("v20.11.1"), Some(&browsers));
        assert!(!ok);
        assert!(
            said.contains("npx playwright install --with-deps chromium"),
            "{said}"
        );

        std::fs::create_dir_all(browsers.join("chromium-1140")).unwrap();
        std::fs::create_dir_all(browsers.join("ffmpeg-1010")).unwrap();
        let (ok, said) = e2e_readiness(Some("v20.11.1"), Some(&browsers));
        assert!(ok, "{said}");
        assert_eq!(said, "node v20.11.1; browsers: chromium-1140");
        assert!(e2e_readiness(Some("v20.11.1"), None).0);
    }

    /// A folder whose `e2e` check is `command`, with the script for a change's browser tests,
    /// a manifest that takes any Playwright from 1.55.0 and a lockfile that pins 1.58.2.
    fn e2e_folder(dir: &Path, command: &str) -> Share {
        for folder in ["scripts", "e2e"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        write("scripts/e2e-changed.mjs", "");
        write(
            "e2e/package.json",
            r#"{"engines": {"node": ">=20"}, "devDependencies": {"@playwright/test": "^1.55.0"}}"#,
        );
        write(
            crate::e2e::LOCKFILE,
            r#"{"lockfileVersion": 3, "packages": {
                "": {"devDependencies": {"@playwright/test": "^1.55.0"}},
                "node_modules/@playwright/test": {"version": "1.58.2"}}}"#,
        );
        share(dir, &[("e2e", command)], true)
    }

    const E2E_CHANGED: &str = "node scripts/e2e-changed.mjs";

    #[test]
    fn doctor_shows_the_playwright_version_an_e2e_checks_lockfile_asks_for() {
        let home = tempfile::tempdir().unwrap();
        let tools = fake_path(&[("node", "v22.1.0"), ("npm", "10.7.0"), ("cargo", "cargo 1")]);
        let browsers = home.path().join("ms-playwright");
        std::fs::create_dir_all(browsers.join("chromium-1140")).unwrap();
        let said = |shares: &[Share]| {
            let path = tools.path().as_os_str();
            e2e_detail(shares, Some("v22.1.0"), Some(&browsers), path)
        };
        let app = e2e_folder(&home.path().join("app"), E2E_CHANGED);
        let today = "node v22.1.0; browsers: chromium-1140";
        let asks = "app: e2e/package-lock.json asks for Playwright 1.58.2";
        assert_eq!(said(&[app]), (true, format!("{today}; {asks}")));

        // A bare check, or another command, has today's line, whatever its folder's e2e/ has.
        for command in [crate::e2e::DEFAULT_COMMAND, "npm run e2e"] {
            let other = e2e_folder(&home.path().join("other"), command);
            std::fs::remove_file(other.path.join(crate::e2e::LOCKFILE)).unwrap();
            assert_eq!(said(&[other]), (true, today.to_owned()));
        }
        assert_eq!(said(&[]), (true, today.to_owned()));
    }

    #[test]
    fn doctor_says_what_an_e2e_check_of_a_changes_tests_lacks() {
        let home = tempfile::tempdir().unwrap();
        let all = fake_path(&[("node", "v22.1.0"), ("npm", "10.7.0"), ("cargo", "cargo 1")]);
        let browsers = home.path().join("ms-playwright");
        std::fs::create_dir_all(browsers.join("chromium-1140")).unwrap();
        let app = e2e_folder(&home.path().join("app"), E2E_CHANGED);
        let asks = "asks for Playwright 1.58.2";
        let lacks = |tools: &Path, node: Option<&str>, browsers: &Path| {
            let app = std::slice::from_ref(&app);
            let (ok, said) = e2e_detail(app, node, Some(browsers), tools.as_os_str());
            assert!(!ok, "{said}");
            said
        };

        // Tools it needs, each with its fix; the version is still shown.
        let old = fake_path(&[("node", "v18.19.0")]);
        let said = lacks(old.path(), Some("v18.19.0"), &browsers);
        for part in [
            asks,
            "Node 18.19.0 is older than",
            "npm isn't installed",
            "https://rustup.rs",
        ] {
            assert!(said.contains(part), "{part:?} in {said}");
        }
        let none = tempfile::tempdir().unwrap();
        let said = lacks(none.path(), None, &browsers);
        assert!(said.starts_with("Node.js 18+ is needed"), "{said}");
        assert!(!said.contains("Node isn't installed"), "said once: {said}");

        // Chromium, by the locked version: another browser doesn't do.
        let firefox = home.path().join("firefox-only");
        std::fs::create_dir_all(firefox.join("firefox-1400")).unwrap();
        let said = lacks(all.path(), Some("v22.1.0"), &firefox);
        let fix = "npx playwright@1.58.2 install --with-deps chromium";
        assert!(said.contains(asks) && said.contains(fix), "{said}");

        // The lockfile, malformed then missing, and the script.
        let lockfile = app.path.join(crate::e2e::LOCKFILE);
        std::fs::write(&lockfile, "{").unwrap();
        let said = lacks(all.path(), Some("v22.1.0"), &browsers);
        assert!(
            said.contains("package-lock.json isn't valid JSON"),
            "{said}"
        );
        std::fs::remove_file(&lockfile).unwrap();
        std::fs::remove_file(app.path.join("scripts/e2e-changed.mjs")).unwrap();
        assert_eq!(
            lacks(all.path(), Some("v22.1.0"), &browsers),
            "node v22.1.0; browsers: chromium-1140; app: scripts/e2e-changed.mjs is missing; \
             e2e/package-lock.json is missing"
        );
    }

    /// #2268: `proofkin doctor` checks a profile's work folders where the profile keeps its
    /// worktrees and clones, for the OS it runs on, with antivirus's share of the processors
    /// during the profile's last checks as the Proofkin home kept them, and points to the
    /// setup that fixes them.
    #[test]
    fn doctor_checks_a_profiles_work_folders_with_antivirus_during_its_last_checks() {
        use crate::work_folders::antivirus::{Window, keep};
        use crate::work_folders::{Os, fake::Fake};
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let (worktrees, clones) = (profile.worktrees_dir(), profile.repos_dir());
        let window = Window {
            at_ms: 1,
            millis: 10_000,
            processors: 4,
            antivirus: BTreeMap::from([("MsMpEng".to_owned(), 20_000)]),
            check_cpu_ms: None,
            checks: None,
        };
        keep(home.path(), &worktrees.join("app"), window).unwrap();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let (worktrees, clones, root) = (text(&worktrees), text(&clones), text(home.path()));
        let facts = Fake::new(Os::Windows)
            .exists(&[worktrees.as_str(), clones.as_str()])
            .volume(&root, "C:\\", "NTFS")
            .answer(
                "fsutil devdrv query",
                Ok("Developer volumes are enabled.\n"),
            )
            .answer(
                "fsutil devdrv query C:",
                Ok("This is not a developer volume.\n"),
            );

        let lines = work_folder_lines(&profile, &facts, home.path());
        assert_eq!(
            lines[0],
            "  Work folders of profile p (its worktrees, clones and toolchain caches) on Windows:"
        );
        assert_eq!(lines.len(), 3, "{lines:#?}");
        for want in [
            "  MISS dev drive ".to_owned(),
            format!("C: isn't a Dev Drive, and holds the worktrees ({worktrees}) and the clones"),
            "(Defender used 50% of the processors during the profile's last check)".to_owned(),
        ] {
            assert!(lines[1].contains(&want), "{want:?} in {}", lines[1]);
        }
        for want in [
            "  MISS antivirus ",
            "Defender used 50% of the processors (2.0 of 4, on average) during the profile's \
             last check: MsMpEng 2.0",
            "Fix: move the work folders to a Dev Drive, which Defender scans in performance \
             mode: proofkin setup work-drive --profile p",
        ] {
            assert!(lines[2].contains(want), "{want:?} in {}", lines[2]);
        }
    }

    /// #5056: a check's or a hook's tool that isn't on PATH isn't to be installed while the
    /// work drive with its folder isn't mounted; another tool keeps its line.
    #[test]
    fn doctor_leaves_out_a_checks_tools_that_a_missing_work_drive_took_away() {
        use crate::work_drive::missing::tests::missing_w;
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let app = home.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let both = checks(&[("build", "dotnet build"), ("test", "node --test")]);
        profile
            .update_shares(|shares| {
                let access = crate::llm::Access::Full;
                shares.add_with("app", &app, access, both, false).map(drop)
            })
            .unwrap();
        let found = |missing: Option<MissingDrive>| {
            let empty = std::ffi::OsStr::new("");
            let (ready, told) =
                check_tools_ready(&profile, empty, missing.as_ref(), |_| {}).unwrap();
            (ready, told["app"].len())
        };
        assert_eq!(found(Some(missing_w(true))), (false, 1), "only .NET's");
        assert_eq!(found(Some(missing_w(false))), (false, 2));
        assert_eq!(found(None), (false, 2));

        use crate::hook_setup::Tool;
        let drive = missing_w(true);
        let took = [Tool::Node, Tool::PreCommit, Tool::Lefthook].map(|tool| {
            let text = format!("it needs {}: {}", tool.name(), tool.hint());
            took_hook_tool(&drive, &text)
        });
        assert_eq!(took, [true, false, false]);
    }

    /// A project folder's tool that the missing work drive has is no misfit, and its line still
    /// says what the folder asks for; one that the drive doesn't explain is.
    #[test]
    fn doctor_calls_no_version_a_misfit_while_its_tools_drive_is_missing() {
        use crate::work_drive::missing::tests::missing_w;
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let app = home.path().join("app");
        std::fs::create_dir(&app).unwrap();
        for (file, text) in [
            (".nvmrc", "20\n"),
            ("go.mod", "module a\ngo 1.22\n"),
            ("rust-toolchain", "1.91\n"),
        ] {
            std::fs::write(app.join(file), text).unwrap();
        }
        profile
            .update_shares(|store| {
                store.shares.push(share(&app, &[], false));
                Ok(())
            })
            .unwrap();
        let lines = |missing: Option<MissingDrive>| {
            let empty = std::ffi::OsStr::new("");
            project_version_lines(&profile, empty, missing.as_ref()).unwrap()
        };
        let go = "  MISS go app                 go.mod says 1.22; this machine has no Go on PATH";
        assert_eq!(
            lines(Some(missing_w(true))),
            [
                "       node app               .nvmrc says 20; this machine's Node is on a drive \
                 that isn't mounted",
                go,
                "       rustc app              rust-toolchain says 1.91; this machine's Rust is \
                 on a drive that isn't mounted",
            ]
        );
        let found = lines(None);
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|l| l.starts_with("  MISS ")), "{found:?}");
    }

    /// #5056: while Node.js is gone with the missing work drive, doctor leaves out only what its
    /// absence causes of the built-in MCP servers, never a server's own error.
    #[tokio::test]
    async fn doctor_keeps_a_dev_box_servers_own_error_while_node_is_on_the_missing_drive() {
        use crate::mcp_preset::DEVBOX_VERSION;
        let home = tempfile::tempdir().unwrap();
        let no_node = home.path().join("no-node");
        let install = |version: &str| {
            Install::in_home(home.path(), version).map(|install| install.with_node(&no_node))
        };
        let server = |name: &str, version: &str| {
            let version = version.to_owned();
            (name.to_owned(), McpPreset::DevBox { version })
        };
        let offered = [
            server("alice's app/devbox", DEVBOX_VERSION),
            server("bob's ops/boxes", "latest"),
        ];
        let account = AzAccount::SignedOut;
        let lines = built_in_mcp_lines(&offered, None, true, None, &account, install).await;
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[0].contains("Azure sign-in"), "{lines:#?}");
        let error = format!("{:#}", install("latest").unwrap_err());
        for want in ["bob's ops/boxes", &error] {
            assert!(lines[1].contains(want), "{want} in {lines:#?}");
        }

        let lines = built_in_mcp_lines(&[], None, true, None, &account, install).await;
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("Azure sign-in"), "{lines:#?}");
    }

    /// #5056: with RUSTUP_HOME on the missing work drive, doctor leaves out the folders' Rust
    /// checks only when rustup says it has no toolchain, never when the `rustc` on PATH can't
    /// start or fails otherwise.
    #[test]
    fn doctor_checks_rust_when_rustc_cant_start_though_the_work_drive_is_missing() {
        let missing = crate::work_drive::missing::tests::missing_w(false);
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("rustc.exe");
        std::fs::write(&broken, "not a program").unwrap();
        assert!(!rust_on_drive(&missing, Some(&broken), &SystemRust));
        assert!(rust_on_drive(&missing, None, &SystemRust));

        for (said, explained) in [
            (
                "error: could not create home directory: 'W:\\rustup': The system cannot find \
                 the path specified. (os error 3)",
                true,
            ),
            (
                "error: rustup could not choose a version of rustc to run, because one wasn't \
                 specified explicitly, and no default is configured.",
                true,
            ),
            ("error: toolchain 'stable' is not installed", true),
            (
                "error: 'rustc.exe' is not installed for the toolchain 'stable'",
                false,
            ),
            ("exit code: 0xc0000135", false),
        ] {
            let rust = fake(|_, _| Err(ToolError::Failed(said.to_owned())));
            let found = rust_on_drive(&missing, Some(Path::new("rustc")), &rust);
            assert_eq!(found, explained, "{said}");
        }
        let works = fake(|_, _| Ok("rustc 1.101.0".to_owned()));
        assert!(!rust_on_drive(&missing, Some(Path::new("rustc")), &works));
    }

    /// A fake rustup and rustc: answers each command (`rustup show active-toolchain`) by folder.
    struct FakeRust<F>(F);

    impl<F: Fn(&Path, &str) -> Result<String, ToolError>> RustTools for FakeRust<F> {
        fn run(&self, dir: &Path, program: &str, args: &[&str]) -> Result<String, ToolError> {
            (self.0)(dir, &format!("{program} {}", args.join(" ")))
        }
    }

    fn fake<F: Fn(&Path, &str) -> Result<String, ToolError>>(answer: F) -> FakeRust<F> {
        FakeRust(answer)
    }

    fn checks(commands: &[(&str, &str)]) -> BTreeMap<String, String> {
        commands
            .iter()
            .map(|(name, command)| (name.to_string(), command.to_string()))
            .collect()
    }

    /// A repository with this `Cargo.toml`, and a worktree root beside it.
    fn folders(manifest: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let (repo, root) = (home.path().join("repo"), home.path().join("worktrees"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(repo.join("Cargo.toml"), manifest).unwrap();
        (home, repo, root)
    }

    const COMPONENTS: &str = "cargo-x86_64-unknown-linux-gnu
clippy-x86_64-unknown-linux-gnu
rust-std-x86_64-unknown-linux-gnu
rustc-x86_64-unknown-linux-gnu
rustfmt-x86_64-unknown-linux-gnu
";

    const ACTIVE: &str = "rustup show active-toolchain";
    const RUSTC: &str = "rustc --version";
    const COMPONENT_LIST: &str = "rustup component list --installed";

    const PACKAGE_1_85: &str = "[package]\nname = \"app\"\nrust-version = \"1.85\"\n";

    #[test]
    fn doctor_names_workers_behind_ci_or_a_pin_and_skips_current_and_unknown_versions() {
        use crate::shares::ShareInfo;
        use crate::telemetry::{MachinePeer, MachinesReport};

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        CiHistory::remember(&profile, "github.com", "a/app", "1.101.0").unwrap();
        let ci = CiHistory::load(&profile).unwrap();
        std::fs::write(
            home.path().join("rust-toolchain.toml"),
            "[toolchain]\nchannel = '1.100.1'\n",
        )
        .unwrap();
        let folder = |name: &str, version: &str| ShareInfo {
            name: name.into(),
            repo: Some(format!("a/{name}")),
            toolchain: Some(ShareToolchain {
                rustc: Some(version.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut pinned = folder("lib", "1.99.0");
        pinned.toolchain.as_mut().unwrap().pinned = crate::toolchain::pinned(home.path());
        let peer = MachinePeer {
            name: "belton-devbox".into(),
            rust: ci.peer(&[
                folder("app", "1.100.1"),
                pinned,
                folder("unknown", "1.99.0"),
            ]),
            ..Default::default()
        };
        let current = MachinePeer {
            name: "current".into(),
            rust: ci.peer(&[folder("app", "1.101.0")]),
            ..Default::default()
        };
        let report: MachinesReport = serde_json::from_value(serde_json::json!({
            "peers": [peer, current, {"name": "older-agent", "running": 0, "slots": 0}]
        }))
        .unwrap();
        let lines = peer_rust_lines(&report);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("belton-devbox runs rustc 1.100.1, CI last used 1.101.0"));
        assert!(
            lines[1].contains("belton-devbox runs rustc 1.99.0, rust-toolchain.toml pins 1.100.1")
        );
    }

    #[test]
    fn doctor_says_a_default_toolchain_older_than_rust_version_and_how_to_update_it() {
        let (_home, repo, root) = folders(PACKAGE_1_85);
        let pinned = fake(|_, command| match command {
            ACTIVE => Ok("1.80.0-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC => Ok("rustc 1.80.0 (051478957 2024-07-21)\n".into()),
            other => panic!("ran {other}"),
        });
        let test = checks(&[("test", "cargo test --locked")]);
        let found = check_rust_toolchains(&pinned, "app", &repo, &test, Some(&root));
        assert_eq!(found.len(), 2);
        assert_eq!(
            (&*found[0].what, &*found[1].what),
            ("rust app", "rust app worktrees")
        );
        for (check, dir) in found.iter().zip([&repo, &root]) {
            assert!(!check.ok());
            assert_eq!(check.source, Some(ToolchainSource::Default));
            assert_eq!(check.rustc.as_deref(), Some("1.80.0"));
            let [problem] = &check.problems[..] else {
                panic!("{:?}", check.problems)
            };
            assert!(
                problem.starts_with(
                    "rustc 1.80.0 is older than rust-version 1.85; \
                     fix: rustup override set stable --path "
                ) && problem.contains(&dir.display().to_string())
                    && problem.ends_with(" (or rustup default stable)"),
                "{problem}"
            );
        }

        // A default that follows stable only needs updating.
        let stale = fake(|_, command| match command {
            ACTIVE => Ok("stable-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC => Ok("rustc 1.84.1 (e71f9a9a9 2025-01-27)".into()),
            other => panic!("ran {other}"),
        });
        let found = check_rust_toolchains(&stale, "app", &repo, &test, None);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].detail(),
            "stable-x86_64-unknown-linux-gnu from the default toolchain; \
             rustc 1.84.1 is older than rust-version 1.85; fix: rustup update stable"
        );
    }

    #[test]
    fn doctor_names_a_directory_override_on_the_worktree_root_and_how_to_change_it() {
        let manifest = "[workspace]\nmembers = [\"cli\"]\n\n[workspace.package]\n\
                        rust-version = \"1.85.0\" # MSRV\n\n[package]\nname = \"app\"\n\
                        rust-version.workspace = true\n";
        let (_home, repo, root) = folders(manifest);
        let overridden = format!(
            "1.70.0-x86_64-pc-windows-msvc (directory override for '{}')",
            root.display()
        );
        let rust = fake(|dir, command| match command {
            ACTIVE if dir == root.as_path() => Ok(overridden.clone()),
            ACTIVE => Ok("stable-x86_64-pc-windows-msvc (default)".into()),
            RUSTC if dir == root.as_path() => Ok("rustc 1.70.0 (90c5418 2023)".into()),
            RUSTC => Ok("rustc 1.91.0 (f8297e351 2025-10-28)".into()),
            COMPONENT_LIST => Ok(COMPONENTS.into()),
            other => panic!("ran {other}"),
        });
        let fmt = checks(&[("fmt", "cargo fmt --check")]);
        let found = check_rust_toolchains(&rust, "app", &repo, &fmt, Some(&root));

        assert!(found[0].ok(), "{}", found[0].detail());
        assert_eq!(
            found[0].notes,
            [
                "rustc 1.91.0 meets rust-version 1.85.0",
                "rustfmt installed"
            ]
        );
        let worktrees = &found[1];
        assert_eq!(
            worktrees.source,
            Some(ToolchainSource::DirectoryOverride(root.clone()))
        );
        assert!(
            worktrees.detail().starts_with(&format!(
                "1.70.0-x86_64-pc-windows-msvc from a directory override for {}; ",
                root.display()
            )),
            "{}",
            worktrees.detail()
        );
        let [problem] = &worktrees.problems[..] else {
            panic!("{:?}", worktrees.problems)
        };
        assert!(
            problem.starts_with(
                "rustc 1.70.0 is older than rust-version 1.85.0; \
                 fix: rustup override set stable --path "
            ) && problem.contains(&root.display().to_string()),
            "{problem}"
        );
    }

    #[test]
    fn doctor_says_when_rustup_toolchain_picks_an_old_toolchain_and_where_to_change_it() {
        let (_home, repo, _root) = folders(PACKAGE_1_85);
        let rust = fake(|_, command| match command {
            ACTIVE => Ok(format!(
                "1.79.0-aarch64-apple-darwin (overridden by environment variable {})",
                "RUSTUP_TOOLCHAIN"
            )),
            RUSTC => Ok("rustc 1.79.0 (129f3b996 2024-06-10)".into()),
            other => panic!("ran {other}"),
        });
        let test = checks(&[("test", "cargo test")]);
        let found = check_rust_toolchains(&rust, "app", &repo, &test, None);
        assert_eq!(found[0].source, Some(ToolchainSource::Environment));
        assert_eq!(
            found[0].detail(),
            "1.79.0-aarch64-apple-darwin from RUSTUP_TOOLCHAIN in this shell; \
             rustc 1.79.0 is older than rust-version 1.85; fix: set RUSTUP_TOOLCHAIN=stable \
             (or remove it) where the agent starts, then restart the agent"
        );
    }

    #[test]
    fn rustup_reasons_are_read_as_the_default_an_override_the_environment_or_a_file() {
        let source = |line: &str| parse_active_toolchain(line).unwrap().1;
        // rustup 1.27 and 1.28 say it differently.
        for line in [
            "stable-x86_64-pc-windows-msvc (default)",
            "stable-x86_64-pc-windows-msvc (it's the default toolchain)\n",
        ] {
            assert_eq!(source(line), ToolchainSource::Default);
        }
        assert_eq!(
            source("1.79.0-x86_64 (environment override by RUSTUP_TOOLCHAIN)"),
            ToolchainSource::Environment
        );
        assert_eq!(
            source("nightly-x86_64 (directory override for '/home/me/.proofkin-worktrees/me')"),
            ToolchainSource::DirectoryOverride("/home/me/.proofkin-worktrees/me".into())
        );
        let file = "1.85.0-x86_64 (overridden by '/src/app/rust-toolchain.toml')";
        assert_eq!(
            parse_active_toolchain(file),
            Some((
                "1.85.0-x86_64".to_owned(),
                ToolchainSource::ToolchainFile("/src/app/rust-toolchain.toml".into())
            ))
        );
        assert_eq!(parse_active_toolchain("\n"), None);
    }

    #[test]
    fn doctor_names_a_missing_clippy_and_the_command_that_adds_it() {
        let (_home, repo, _root) = folders(PACKAGE_1_85);
        let rust = fake(|_, command| match command {
            ACTIVE => Ok("stable-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC => Ok("rustc 1.91.0 (f8297e351 2025-10-28)".into()),
            COMPONENT_LIST => Ok(COMPONENTS
                .lines()
                .filter(|c| !c.starts_with("clippy"))
                .collect::<Vec<_>>()
                .join("\n")),
            other => panic!("ran {other}"),
        });
        let lint = checks(&[
            (
                "clippy",
                "cargo clippy --all-targets --locked -- -D warnings",
            ),
            ("fmt", "cargo fmt --check"),
        ]);
        let found = check_rust_toolchains(&rust, "app", &repo, &lint, None);
        assert_eq!(
            found[0].problems,
            ["clippy isn't installed and a check uses it; \
                 fix: rustup component add clippy --toolchain stable-x86_64-unknown-linux-gnu"]
        );
        assert_eq!(
            found[0].notes,
            ["rustc 1.91.0 meets rust-version 1.85", "rustfmt installed"]
        );

        // Checks that use neither component don't need them.
        let test = checks(&[("test", "cargo test")]);
        let found = check_rust_toolchains(&rust, "app", &repo, &test, None);
        assert!(found[0].ok(), "{}", found[0].detail());
        assert_eq!(found[0].notes, ["rustc 1.91.0 meets rust-version 1.85"]);
    }

    #[test]
    fn without_a_rust_version_doctor_reports_the_toolchain_and_compares_nothing() {
        let (_home, repo, root) = folders("[package]\nname = \"app\"\nversion = \"0.1.0\"\n");
        let rust = fake(|_, command| match command {
            ACTIVE => Ok("stable-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC => Ok("rustc 1.91.0 (f8297e351 2025-10-28)".into()),
            other => panic!("ran {other}"),
        });
        let test = checks(&[("test", "cargo test")]);
        let found = check_rust_toolchains(&rust, "app", &repo, &test, None);
        assert!(found[0].ok());
        assert_eq!(
            found[0].detail(),
            "stable-x86_64-unknown-linux-gnu from the default toolchain; \
             rustc 1.91.0, no rust-version in Cargo.toml to compare with"
        );

        // A folder whose checks don't run Cargo isn't asked about.
        let nothing = fake(|_, command| panic!("ran {command}"));
        let npm = checks(&[("test", "npm test"), ("lint", "npx eslint .")]);
        assert!(check_rust_toolchains(&nothing, "web", &repo, &npm, Some(&root)).is_empty());
    }

    #[test]
    fn worktrees_without_an_override_use_the_repositorys_toolchain_file() {
        let (_home, repo, root) = folders(PACKAGE_1_85);
        std::fs::write(
            repo.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.86.0\"\n",
        )
        .unwrap();
        let file = repo.join("rust-toolchain.toml");
        let pinned = format!(
            "1.86.0-x86_64-unknown-linux-gnu (overridden by '{}')",
            file.display()
        );
        let rust = fake(|dir, command| match command {
            ACTIVE if dir == repo.as_path() => Ok(pinned.clone()),
            ACTIVE => Ok("1.80.0-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC if dir == repo.as_path() => Ok("rustc 1.86.0 (05f9846f8 2025)".into()),
            other => panic!("ran {other} in {}", dir.display()),
        });
        let test = checks(&[("test", "cargo test")]);
        let found = check_rust_toolchains(&rust, "app", &repo, &test, Some(&root));
        assert_eq!(found[0].source, Some(ToolchainSource::ToolchainFile(file)));
        assert!(found[0].ok() && found[1].ok(), "{found:?}");
        assert_eq!(
            found[1].notes,
            [
                "no override here, so tasks' worktrees use the repository's \
                 rust-toolchain.toml as the folder does"
            ]
        );
    }

    fn share(path: &Path, commands: &[(&str, &str)], worktrees: bool) -> Share {
        Share {
            name: "app".into(),
            path: path.to_path_buf(),
            max_access: crate::llm::Access::Full,
            checks: checks(commands),
            worktrees,
            task_limit: None,
            mcp: BTreeMap::new(),
            team: None,
            team_model: false,
            team_approval: false,
            pull_requests: false,
            pull_request_approval: false,
            pull_request_checks: Vec::new(),
            ci_checks: Vec::new(),
            review_from: Vec::new(),
            merge_without_ci: false,
            skill: None,
        }
    }

    #[test]
    fn doctor_says_what_each_project_folder_asks_for_and_keeps_its_lines_on_the_checks_tools() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let tools = [("node", "v20.11.1"), ("npm", "10.2.4")];
        let path = crate::check_tools::tests::fake_path(&tools);
        let path = path.path().as_os_str();
        let tools_lines = || {
            let mut lines = Vec::new();
            let (ready, _) =
                check_tools_ready(&profile, path, None, |line| lines.push(line)).unwrap();
            (ready, lines)
        };
        assert_eq!(
            tools_lines(),
            (
                true,
                vec![
                    "  tools   p              no shared folder's checks run Node, Python, Go, \
                     .NET, Java or make"
                        .to_owned()
                ]
            )
        );
        assert_eq!(
            project_version_lines(&profile, path, None).unwrap(),
            ["  versions p             no shared folder has a file that asks for one"]
        );

        let app = home.path().join("app");
        for (folder, file, text) in [
            (
                "site",
                "package.json",
                r#"{"engines": {"node": ">=24 <25"}}"#,
            ),
            ("web", ".nvmrc", "20\n"),
            ("web", "package.json", r#"{"engines": {"node": ">=22"}}"#),
        ] {
            std::fs::create_dir_all(app.join(folder)).unwrap();
            std::fs::write(app.join(folder).join(file), text).unwrap();
        }
        let commands = [("lint", "pnpm lint"), ("test", "npm test")];
        let shared = share(&app, &commands, false);
        profile
            .update_shares(|store| {
                store.shares.push(shared);
                Ok(())
            })
            .unwrap();
        let (ready, lines) = tools_lines();
        assert!(!ready);
        assert_eq!(
            lines,
            [
                "  OK   node app               Node 20.11.1",
                "  OK   npm app                npm 10.2.4",
                "  MISS pnpm app               pnpm isn't installed (not on PATH) and the lint \
                 check needs it; fix: corepack enable pnpm (it comes with Node.js), or npm \
                 install -g pnpm",
            ]
        );
        assert_eq!(
            project_version_lines(&profile, path, None).unwrap(),
            [
                "  MISS node app/site          site/package.json (engines.node) says >=24 <25; \
                 this machine's Node 20.11.1 doesn't fit",
                "  OK   node app/web           web/.nvmrc says 20; this machine's Node 20.11.1 \
                 fits",
                "                              web/.nvmrc says 20, web/package.json \
                 (engines.node) says >=22; the first counts",
            ]
        );
    }

    #[test]
    fn peers_learn_a_shares_toolchain_where_its_checks_run_without_paths() {
        let (_home, repo, root) = folders(PACKAGE_1_85);
        let overridden = format!(
            "1.70.0-x86_64-pc-windows-msvc (directory override for '{}')",
            root.display()
        );
        let rust = fake(|dir, command| match command {
            ACTIVE if dir == root.as_path() => Ok(overridden.clone()),
            ACTIVE => Ok("stable-x86_64-pc-windows-msvc (default)".into()),
            RUSTC if dir == root.as_path() => Ok("rustc 1.70.0 (90c5418 2023)".into()),
            RUSTC => Ok("rustc 1.91.0 (f8297e351 2025-10-28)".into()),
            COMPONENT_LIST => Ok(COMPONENTS.into()),
            other => panic!("ran {other}"),
        });
        let commands = [
            ("clippy", "cargo clippy -- -D warnings"),
            ("test", "cargo test"),
            ("lint", "npx eslint ."),
        ];

        // Tasks' worktrees run the checks under the worktree root's old override.
        let toolchain = share_toolchain(&rust, &share(&repo, &commands, true), &root).unwrap();
        assert_eq!(
            serde_json::to_value(&toolchain).unwrap(),
            serde_json::json!({
                "rustc": "1.70.0",
                "source": "directory_override",
                "rust_version": "1.85",
                "meets": false,
                "failing": ["clippy", "test"],
            })
        );
        assert_eq!(
            toolchain.warning().as_deref(),
            Some("Rust 1.70.0, needs 1.85: its clippy and test checks will fail")
        );

        // Tasks in the folder itself run them under its default.
        let toolchain = share_toolchain(&rust, &share(&repo, &commands, false), &root).unwrap();
        assert_eq!(
            serde_json::to_value(&toolchain).unwrap(),
            serde_json::json!({
                "rustc": "1.91.0",
                "source": "default",
                "rust_version": "1.85",
                "meets": true,
            })
        );
        assert_eq!(toolchain.warning(), None);

        // Nothing to say of a folder whose checks don't run Cargo.
        let npm = share(&repo, &[("test", "npm test")], true);
        assert_eq!(share_toolchain(&rust, &npm, &root), None);
    }

    #[test]
    fn a_missing_clippy_fails_only_the_checks_that_use_it() {
        let (_home, repo, root) = folders("[package]\nname = \"app\"\n");
        let rust = fake(|_, command| match command {
            ACTIVE => Ok("1.93.1-x86_64-unknown-linux-gnu (default)".into()),
            RUSTC => Ok("rustc 1.93.1 (01f6ddf75 2026-02-11)".into()),
            COMPONENT_LIST => Ok("cargo-x86_64-unknown-linux-gnu\nrustfmt-x86_64\n".into()),
            other => panic!("ran {other}"),
        });
        let commands = [
            ("lint", "cargo fmt --check && cargo clippy"),
            ("test", "cargo test"),
        ];
        let toolchain = share_toolchain(&rust, &share(&repo, &commands, false), &root).unwrap();
        assert_eq!(
            (
                toolchain.meets,
                &toolchain.missing[..],
                &toolchain.failing[..]
            ),
            (None, &["clippy".to_owned()][..], &["lint".to_owned()][..])
        );
        assert_eq!(
            toolchain.warning().as_deref(),
            Some("Rust 1.93.1 without clippy: its lint check will fail")
        );
        assert!(toolchain.holds_back(&["lint".to_owned()]));
        assert!(!toolchain.holds_back(&["test".to_owned()]));
    }

    #[test]
    fn a_shares_toolchain_is_measured_at_start_then_hourly_or_when_its_checks_change() {
        let (_home, repo, _root) = folders(PACKAGE_1_85);
        let app = share(&repo, &[("test", "cargo test")], true);
        let start = Instant::now();
        let mut toolchains = Toolchains::default();
        assert_eq!(
            toolchains.due(std::slice::from_ref(&app), start),
            std::slice::from_ref(&app)
        );
        let old = ShareToolchain {
            rustc: Some("1.80.0".into()),
            meets: Some(false),
            failing: vec!["test".into()],
            ..ShareToolchain::default()
        };
        assert!(toolchains.record(&app, start, Some(old.clone())));
        assert_eq!(toolchains.get("app"), Some(&old));

        let later = start + TOOLCHAIN_EVERY - Duration::from_secs(1);
        assert!(toolchains.due(std::slice::from_ref(&app), later).is_empty());
        let hour = start + TOOLCHAIN_EVERY;
        assert_eq!(
            toolchains.due(std::slice::from_ref(&app), hour),
            std::slice::from_ref(&app)
        );
        // The same answer again isn't news for peers.
        assert!(!toolchains.record(&app, hour, Some(old.clone())));

        let mut clippy = app.clone();
        clippy.checks.insert("clippy".into(), "cargo clippy".into());
        assert_eq!(
            toolchains.due(std::slice::from_ref(&clippy), hour),
            std::slice::from_ref(&clippy)
        );

        // A folder no longer shared is forgotten.
        assert!(toolchains.due(&[], hour).is_empty());
        assert_eq!(toolchains.get("app"), None);
    }
}
