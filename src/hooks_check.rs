//! The built-in check `hooks` (#2523): runs a repository's own pre-commit and commit-msg hooks
//! on a step's change, the way the checks after the model run: in a check slot, without the
//! inherited credentials, within the checks' time limit, its failures going back to the model.
//!
//! Proofkin's own git operations never run a repository's hooks (see `git_command` in
//! [`crate::worktree`]): hook code is the repository's, and a model's change could rewrite a
//! hook. So this check:
//! - finds the hook setups of the commit the step started from, on its base branch, as
//!   [`crate::hook_setup`] finds them for Connect and doctor: pre-commit's
//!   `.pre-commit-config.yaml`, husky's `.husky/`, lefthook's config, and a hooks folder
//!   committed to the repository that `core.hooksPath` names. Scripts only in a clone's
//!   `.git/hooks` never run, and Proofkin's own `core.hooksPath` is never the repository's;
//! - takes their config and scripts (with those a pre-commit config's local `script` hooks
//!   run) from that commit's tree into a scratch folder of their own, never from the step's
//!   worktree, so a hook config or script the step changed never runs;
//! - runs them on a copy: a repository of its own with that commit checked out and the step's
//!   changes on it, staged, so they never change the step's work. They run as programs, never
//!   through git as git hooks: pre-commit on the files the step changed (each passed as a file
//!   name, never an option: see [`file_operand`]), commit-msg on the step's commit message;
//! - first checks that what they need is installed, as [`crate::hook_setup`] checks it (pre-commit
//!   and the hook environments its config needs, lefthook, Node for husky), and the scripts'
//!   shell: checks have no network to fetch them. If anything is missing, it fails without
//!   running a hook, saying what is missing, on which member, and how to install it;
//! - runs them only on a worker that can isolate them: no network, and writes only in the
//!   check's scratch folder (see [`isolation`]). No worker can yet, since checks run on the
//!   host without an OS sandbox, so it fails without launching a hook, saying which hooks it
//!   found and why it ran none.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::evidence::{CheckOptions, CheckProgress, CheckResult};
use crate::hook_setup::{self, Files, GitTree, HUSKY_DIR, Readiness, Setup};
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::spec::HOOKS;

/// How much of the check's output its result keeps.
const OUTPUT_KEPT: usize = 8_000;
/// How much of a failed hook's output the result keeps.
const RUN_KEPT: usize = 3_000;
/// The longest list of files one pre-commit run gets: a command line has a length limit.
const MAX_FILES_TEXT: usize = 6_000;

/// The files and folders lefthook merges into its config or runs scripts from besides it: the
/// copy has the base commit's, never the step's.
const LEFTHOOK_EXTRAS: &[&str] = &[
    ".lefthook",
    ".lefthook-local",
    "lefthook-local.yml",
    ".lefthook-local.yml",
    "lefthook-local.yaml",
    ".lefthook-local.yaml",
    "lefthook-local.toml",
    ".lefthook-local.toml",
    "lefthook-local.json",
    ".lefthook-local.json",
];
/// The hooks the check runs.
const PRE_COMMIT: &str = "pre-commit";
const COMMIT_MSG: &str = "commit-msg";

/// `setup` as the check's result names it.
fn label(setup: &Setup) -> String {
    match setup {
        Setup::PreCommit { config } => format!("pre-commit ({config})"),
        Setup::Husky { .. } => format!("husky ({HUSKY_DIR}/)"),
        Setup::Lefthook { config } => format!("lefthook ({config})"),
        Setup::HooksPath { folder, .. } => format!("core.hooksPath ({folder}/)"),
    }
}

/// The paths of the base commit's tree `setup` runs from; `scripts` are the files its
/// pre-commit config's local `script` hooks run.
fn paths<'a>(setup: &'a Setup, scripts: &'a [String]) -> Vec<&'a str> {
    match setup {
        Setup::PreCommit { config } => std::iter::once(config.as_str())
            .chain(scripts.iter().map(String::as_str))
            .collect(),
        Setup::Husky { .. } => vec![HUSKY_DIR],
        Setup::Lefthook { config } => {
            let mut paths = vec![config.as_str()];
            paths.extend(LEFTHOOK_EXTRAS);
            paths
        }
        Setup::HooksPath { folder, .. } => vec![folder.as_str()],
    }
}

/// The hook setups of the commit a step started from, as [`crate::hook_setup`] finds them.
pub(crate) struct Found {
    /// Each setup, and what this worker has of what it needs.
    pub(crate) ready: Vec<Readiness>,
    /// The files the pre-commit config's local `script` hooks run.
    pub(crate) scripts: Vec<String>,
}

/// The hook setups of commit `commit` of the repository checked out at `top`, read from that
/// commit's tree with the `core.hooksPath` the clone's config sets, as Connect and doctor read
/// them (see [`crate::hook_setup`]), and what `worker` has of what they need.
pub(crate) async fn setups(top: &Path, commit: &str, worker: hook_setup::Worker) -> Result<Found> {
    let (top, commit) = (top.to_owned(), commit.to_owned());
    tokio::task::spawn_blocking(move || {
        let tree = GitTree::open(&top, &commit)?;
        let hooks_path = hook_setup::configured_hooks_path(&top);
        let setups = hook_setup::detect(&tree, hooks_path.as_deref());
        let mut scripts = Vec::new();
        for setup in &setups {
            if let Setup::PreCommit { config } = setup
                && let Some(text) = tree.read(config)
            {
                scripts.extend(hook_setup::local_scripts(&text));
            }
        }
        let ready = hook_setup::check(setups, &tree, &worker);
        Ok(Found { ready, scripts })
    })
    .await
    .context("finding the hook setups")?
}

/// The commit a step started from, on its base branch, and the folder the check's scratch
/// folders go in.
pub(crate) struct Base<'a> {
    pub(crate) commit: &'a str,
    pub(crate) root: &'a Path,
}

/// `git -C dir <args>`, with hooks off (`no_hooks`: an empty folder), no prompts, no
/// filesystem monitor, no LFS downloads and no inherited credentials.
fn git_command(dir: &Path, no_hooks: Option<&Path>, args: &[&str]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(dir);
    if let Some(no_hooks) = no_hooks {
        cmd.arg("-c")
            .arg(format!("core.hooksPath={}", no_hooks.display()));
    }
    cmd.args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    cmd
}

async fn git_bytes(dir: &Path, no_hooks: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let out = git_command(dir, no_hooks, args)
        .output()
        .await
        .context("running git (is it installed and on PATH?)")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

async fn git(dir: &Path, no_hooks: Option<&Path>, args: &[&str]) -> Result<String> {
    let out = git_bytes(dir, no_hooks, args).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Whether `path`, from git, stays in the folder it is relative to.
fn plain_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// What the step changed since `commit`, in its checkout at `top`: the files it changed or
/// added (new files Git doesn't ignore too), and those it deleted.
async fn changes(top: &Path, no_hooks: &Path, commit: &str) -> Result<(Vec<String>, Vec<String>)> {
    let listed = git(
        top,
        Some(no_hooks),
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            commit,
            "--",
        ],
    )
    .await?;
    let (mut changed, mut deleted) = (Vec::new(), Vec::new());
    let mut fields = listed.split('\0').filter(|f| !f.is_empty());
    while let Some(status) = fields.next() {
        let path = fields.next().context("git didn't name a changed file")?;
        if status.starts_with('D') {
            deleted.push(path.to_owned());
        } else {
            changed.push(path.to_owned());
        }
    }
    let untracked = git(
        top,
        Some(no_hooks),
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )
    .await?;
    changed.extend(
        untracked
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_owned),
    );
    changed.retain(|p| plain_path(p));
    deleted.retain(|p| plain_path(p));
    Ok((changed, deleted))
}

/// Writes `path` (a file or folder) of commit `commit`'s tree into folder `into`, from git's
/// objects: links and submodules are left out.
async fn materialize(
    top: &Path,
    no_hooks: &Path,
    commit: &str,
    path: &str,
    into: &Path,
) -> Result<()> {
    let listing = git(
        top,
        Some(no_hooks),
        &["ls-tree", "-r", "-z", "--full-tree", commit, "--", path],
    )
    .await?;
    for entry in listing.split('\0').filter(|e| !e.is_empty()) {
        let Some((meta, name)) = entry.split_once('\t') else {
            continue;
        };
        let mut parts = meta.split(' ');
        let (Some(mode), Some("blob"), Some(object)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if mode == "120000" || !plain_path(name) {
            continue;
        }
        let bytes = git_bytes(top, Some(no_hooks), &["cat-file", "blob", object]).await?;
        let to = into.join(name);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, bytes).with_context(|| format!("writing {}", to.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// Removes the file, link or folder at `path`, if it is there.
fn remove(path: &Path) -> Result<()> {
    crate::work_drive::copy::remove_tree(path)
        .with_context(|| format!("removing {}", path.display()))
}

/// Makes `work` a repository of its own holding `commit` of the repository checked out at
/// `top` (whose objects it reads, never writes), with `changed` files copied from `top` and
/// `deleted` ones removed. `restore` names paths that then get `commit`'s versions again, from
/// `config`: lefthook reads its config only from the repository it runs in.
#[allow(clippy::too_many_arguments)]
async fn make_copy(
    top: &Path,
    no_hooks: &Path,
    commit: &str,
    work: &Path,
    changed: &[String],
    deleted: &[String],
    restore: &[&str],
    config: &Path,
) -> Result<()> {
    std::fs::create_dir_all(work)?;
    git(work, Some(no_hooks), &["init", "-q"]).await?;
    // The step's files keep their line endings as the repository converts them, and a
    // conversion git would warn of doesn't stop the copy.
    for key in ["core.autocrlf", "core.eol"] {
        if let Ok(value) = git(top, Some(no_hooks), &["config", "--get", key]).await {
            git(work, Some(no_hooks), &["config", key, value.trim()]).await?;
        }
    }
    git(work, Some(no_hooks), &["config", "core.safecrlf", "false"]).await?;
    let common = git(
        top,
        Some(no_hooks),
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let objects = Path::new(common.trim()).join("objects");
    let info = work.join(".git").join("objects").join("info");
    std::fs::create_dir_all(&info)?;
    std::fs::write(
        info.join("alternates"),
        format!("{}\n", objects.to_string_lossy().replace('\\', "/")),
    )?;
    let branch = "refs/heads/hooks-check";
    git(work, Some(no_hooks), &["update-ref", branch, commit]).await?;
    git(work, Some(no_hooks), &["symbolic-ref", "HEAD", branch]).await?;
    git(work, Some(no_hooks), &["read-tree", "HEAD"]).await?;
    git(work, Some(no_hooks), &["checkout-index", "-a", "-f"]).await?;
    for path in deleted {
        remove(&work.join(path))?;
    }
    for path in changed {
        let from = top.join(path);
        let to = work.join(path);
        match std::fs::symlink_metadata(&from) {
            Ok(meta) if meta.is_file() => {
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                remove(&to)?;
                std::fs::copy(&from, &to).with_context(|| format!("copying {path}"))?;
            }
            // A link isn't followed out of the step's folder.
            Ok(_) => {}
            Err(_) => remove(&to)?,
        }
    }
    for path in restore {
        remove(&work.join(path))?;
        let base = config.join(path);
        if base.is_file() {
            std::fs::copy(&base, work.join(path))?;
        } else if base.is_dir() {
            copy_folder(&base, &work.join(path))?;
        }
    }
    git(work, Some(no_hooks), &["add", "-A"]).await?;
    Ok(())
}

fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_folder(&entry.path(), &to.join(entry.file_name()))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Makes the step's `node_modules`, if it has one, readable in the copy: husky's and lefthook's
/// hooks run the repository's Node tools, which the check has no network to fetch.
fn link_node_modules(top: &Path, work: &Path) {
    let from = top.join("node_modules");
    let to = work.join("node_modules");
    if !from.is_dir() || std::fs::symlink_metadata(&to).is_ok() {
        return;
    }
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(&from, &to);
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_dir(&from, &to);
}

/// The scratch folder of one run of the check, removed when it ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = crate::work_drive::copy::remove_tree(&self.0);
    }
}

/// A program the hooks need that isn't installed, or a pre-commit hook environment.
struct Missing {
    what: String,
    needed_by: String,
    how: String,
}

/// One hook to run: what it is called in the result, and the program and arguments it is.
struct HookRun {
    label: String,
    argv: Vec<String>,
    env: Vec<(String, String)>,
}

/// Whether variable `name` is one of the credentials checks run without.
fn is_credential(name: &str) -> bool {
    INHERITED_CREDENTIAL_VARS
        .iter()
        .any(|var| var.eq_ignore_ascii_case(name))
}

/// The value of variable `name` the hooks run with: from `env`, else this process's.
fn var(env: &[(String, String)], name: &str) -> Option<OsString> {
    env.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| OsString::from(value))
        .or_else(|| std::env::var_os(name))
        .filter(|value| !value.is_empty())
}

/// Git for Windows' own `sh` or `bash`, which runs hook scripts there.
#[cfg(windows)]
fn git_shell(name: &str) -> Option<PathBuf> {
    let out = std::process::Command::new("git")
        .arg("--exec-path")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let exec = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    exec.ancestors().take(5).find_map(|dir| {
        ["bin", "usr/bin"]
            .iter()
            .map(|sub| dir.join(sub).join(format!("{name}.exe")))
            .find(|p| p.is_file())
    })
}

/// Where tool `name` is for the hooks, with the `PATH` they run with.
fn find_tool(name: &str, env: &[(String, String)]) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if matches!(name, "sh" | "bash")
            && let Some(found) = git_shell(name)
        {
            return Some(found);
        }
    }
    crate::check_tools::find_program(&var(env, "PATH").unwrap_or_default(), name)
}

/// What [`crate::hook_setup`] looks for the hook tools in: the `PATH` and pre-commit cache the
/// hooks run with, from `env`, else this process's.
fn worker(env: &[(String, String)]) -> hook_setup::Worker {
    hook_setup::Worker {
        path: var(env, "PATH").unwrap_or_default(),
        pre_commit_home: hook_setup::pre_commit_home(|name| {
            var(env, name).and_then(|value| value.into_string().ok())
        }),
    }
}

/// How to install `name`, the program a hook script's first line names.
fn interpreter_hint(name: &str) -> String {
    match name {
        "sh" | "bash" if cfg!(windows) => {
            "install Git for Windows (https://git-scm.com), whose shell runs hook scripts"
                .to_owned()
        }
        other => format!("install `{other}` and put it on the PATH"),
    }
}

/// The program and arguments a hook script's first line (`#!`) names; `sh` without one, as
/// git runs it.
fn interpreter(script: &[u8]) -> Vec<String> {
    let first = script.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(first);
    let Some(rest) = line.trim_end().strip_prefix("#!") else {
        return vec!["sh".to_owned()];
    };
    let mut words: Vec<&str> = rest.split_whitespace().collect();
    if words
        .first()
        .is_some_and(|w| w.rsplit('/').next() == Some("env"))
    {
        words.remove(0);
        if words.first() == Some(&"-S") {
            words.remove(0);
        }
    }
    let Some((program, args)) = words.split_first() else {
        return vec!["sh".to_owned()];
    };
    let mut argv = vec![program.rsplit('/').next().unwrap_or(*program).to_owned()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    argv
}

/// `path` as an argument for a program: Git for Windows' shell reads forward slashes.
fn arg_of(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// Whether this worker can run the hooks isolated, with no network and writing nowhere but the
/// check's scratch folder, and why not when it can't. A hook is the repository's code, so the
/// check launches none where they can't be isolated (#2523). No worker can yet: checks run on
/// the host, without an OS sandbox.
fn isolation() -> std::result::Result<(), String> {
    Err(
        "checks run on its host, with no OS sandbox to deny the hooks the network and writes \
         outside the check's scratch folder"
            .to_owned(),
    )
}

/// Runs the `hooks` check in the step's folder `dir`: the pre-commit and commit-msg hooks of
/// the repository's hook setups on the commit the step started from (`base`), on the step's
/// change since and its commit `message`, for at most `timeout`, with the environment
/// variables `env`. `member` is the agent it runs on, which a missing tool's result names.
/// Passes, saying so, when there is nothing to run, and fails without launching a hook where
/// the worker can't isolate them (see [`isolation`]).
pub(crate) async fn run(
    dir: &Path,
    base: Option<Base<'_>>,
    message: Option<&str>,
    member: &str,
    timeout: Duration,
    env: &[(String, String)],
    progress: impl FnMut(CheckProgress),
) -> CheckResult {
    run_with(
        dir,
        base,
        message,
        member,
        timeout,
        env,
        isolation(),
        progress,
    )
    .await
}

/// [`run`], with `isolated` saying whether the hooks would run isolated, and why not.
#[allow(clippy::too_many_arguments)]
async fn run_with(
    dir: &Path,
    base: Option<Base<'_>>,
    message: Option<&str>,
    member: &str,
    timeout: Duration,
    env: &[(String, String)],
    isolated: std::result::Result<(), String>,
    mut progress: impl FnMut(CheckProgress),
) -> CheckResult {
    let started = Instant::now();
    let deadline = started + timeout;
    let done = |passed: bool, output: String| CheckResult {
        name: HOOKS.to_owned(),
        command: format!("built-in {HOOKS}"),
        exit_code: Some(i32::from(!passed)),
        passed,
        fails_without_change: false,
        timed_out_to_ci: false,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        output: crate::evidence::tail(&crate::redact::redact(&output).0, OUTPUT_KEPT),
        cost: None,
    };
    let Some(base) = base else {
        return done(
            false,
            "check hooks needs the Git commit the step started from, to take the hooks from its \
             base branch and run them on the step's change; this folder has none"
                .to_owned(),
        );
    };
    progress(CheckProgress::Starting);
    let scratch = Scratch(
        base.root
            .join(format!(".hooks-check-{}", uuid::Uuid::new_v4().simple())),
    );
    match prepare(dir, &base, message, member, env, &isolated, &scratch.0).await {
        Err(error) => done(
            false,
            format!("check hooks could not prepare the hooks: {error:#}"),
        ),
        Ok(Prepared::Done(passed, output)) => done(passed, output),
        Ok(Prepared::Run {
            work,
            runs,
            mut notes,
        }) => {
            let slots = crate::check_slots::CheckSlots::for_user();
            let mut failed = Vec::new();
            let mut lines = Vec::new();
            for hook in &runs {
                let left = deadline.saturating_duration_since(Instant::now());
                let options = CheckOptions {
                    env: env
                        .iter()
                        .filter(|(key, _)| !is_credential(key))
                        .chain(&hook.env)
                        .cloned()
                        .collect(),
                    program: Some(hook.argv.clone()),
                    ..CheckOptions::default()
                };
                let (result, _) = crate::evidence::run_check_options(
                    slots.as_ref(),
                    HOOKS,
                    &format!("{HOOKS}: {}", hook.label),
                    &work,
                    left.max(Duration::from_secs(1)),
                    &options,
                    &mut progress,
                )
                .await;
                if result.stop_reason().is_some() {
                    let mut stopped = result;
                    stopped.command = format!("built-in {HOOKS}");
                    return stopped;
                }
                if result.passed {
                    lines.push(format!("- {}: passed", hook.label));
                } else {
                    lines.push(format!("- {}: FAILED", hook.label));
                    failed.push(format!(
                        "$ {}\n{}",
                        hook.label,
                        crate::evidence::tail(result.output.trim_end(), RUN_KEPT)
                    ));
                }
            }
            let short: String = base.commit.chars().take(12).collect();
            let mut summary = vec![format!(
                "Ran the hooks of the commit the step started from (`{short}`) on a copy of \
                 the step's change:"
            )];
            summary.extend(lines);
            summary.append(&mut notes);
            let passed = failed.is_empty();
            let output = if passed {
                summary.join("\n")
            } else {
                [failed.join("\n\n"), summary.join("\n")].join("\n\n")
            };
            done(passed, output)
        }
    }
}

enum Prepared {
    /// The check's outcome, with no hook run.
    Done(bool, String),
    /// The hooks to run in the copy at `work`, and notes for the result.
    Run {
        work: PathBuf,
        runs: Vec<HookRun>,
        notes: Vec<String>,
    },
}

/// Finds the hook setups, checks that what they need is installed and that they would run
/// `isolated`, and makes the copy and the scratch config they run on, in folder `scratch`.
async fn prepare(
    dir: &Path,
    base: &Base<'_>,
    message: Option<&str>,
    member: &str,
    env: &[(String, String)],
    isolated: &std::result::Result<(), String>,
    scratch: &Path,
) -> Result<Prepared> {
    let no_hooks = scratch.join("no-hooks");
    std::fs::create_dir_all(&no_hooks)
        .with_context(|| format!("creating {}", no_hooks.display()))?;
    let top = git(dir, Some(&no_hooks), &["rev-parse", "--show-toplevel"]).await?;
    let top = PathBuf::from(top.trim());
    let commit = git(
        &top,
        Some(&no_hooks),
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^{{commit}}", base.commit),
        ],
    )
    .await
    .with_context(|| format!("finding commit {}", base.commit))?;
    let commit = commit.trim();
    let found = setups(&top, commit, worker(env)).await?;
    if found.ready.is_empty() {
        return Ok(Prepared::Done(
            true,
            "Nothing to run: the commit the step started from has no hook setup (pre-commit's \
             .pre-commit-config.yaml, husky's .husky/, lefthook's config, or a folder committed \
             to the repository that core.hooksPath names). Scripts only in the clone's \
             .git/hooks are never run."
                .to_owned(),
        ));
    }
    let (changed, deleted) = changes(&top, &no_hooks, commit).await?;
    if changed.is_empty() && deleted.is_empty() {
        return Ok(Prepared::Done(
            true,
            "Nothing to run: the step changed no file.".to_owned(),
        ));
    }
    // The hooks' config and scripts, from the base commit's tree only.
    let config = scratch.join("config");
    std::fs::create_dir_all(&config)?;
    for ready in &found.ready {
        for path in paths(&ready.setup, &found.scripts) {
            materialize(&top, &no_hooks, commit, path, &config).await?;
        }
    }
    let work = scratch.join("work");
    let message_file = scratch.join("COMMIT_EDITMSG");
    if let Some(message) = message {
        std::fs::write(&message_file, format!("{}\n", message.trim_end()))?;
    }
    let mut missing: Vec<Missing> = Vec::new();
    let mut runs = Vec::new();
    let mut notes = Vec::new();
    let add_missing = |m: Missing, missing: &mut Vec<Missing>| {
        if !missing
            .iter()
            .any(|o| o.what == m.what && o.needed_by == m.needed_by)
        {
            missing.push(m);
        }
    };
    let mut no_message = false;
    for ready in &found.ready {
        let setup = &ready.setup;
        let label = label(setup);
        // The hook tool and pre-commit's hook environments, as Connect and doctor check them.
        let program = match &ready.tool {
            Some((tool, None)) => {
                let m = Missing {
                    what: format!("`{}`", tool.program()),
                    needed_by: label.clone(),
                    how: tool.hint().to_owned(),
                };
                add_missing(m, &mut missing);
                None
            }
            Some((_, Some(at))) => Some(at.to_string_lossy().into_owned()),
            None => None,
        };
        for environment in ready.environments.iter().filter(|e| !e.installed) {
            let m = Missing {
                what: format!(
                    "the pre-commit hook environment of `{}` at `{}` (hooks {})",
                    environment.repo,
                    environment.rev,
                    environment.hooks.join(", ")
                ),
                needed_by: label.clone(),
                how: format!(
                    "run `pre-commit install-hooks` in the repository on {member}, with network \
                     access: the check runs without it, so it can't fetch them"
                ),
            };
            add_missing(m, &mut missing);
        }
        match setup {
            Setup::PreCommit { config: file } => {
                let Some(program) = program else {
                    continue;
                };
                let config_file = config.join(file);
                let text = std::fs::read_to_string(&config_file).unwrap_or_default();
                let head = vec![
                    program,
                    "run".to_owned(),
                    "--color".to_owned(),
                    "never".to_owned(),
                    "--config".to_owned(),
                    arg_of(&config_file),
                ];
                for argv in pre_commit_file_runs(&head, &changed) {
                    runs.push(HookRun {
                        label: format!("{label}, {PRE_COMMIT}"),
                        argv,
                        env: Vec::new(),
                    });
                }
                if text.contains(COMMIT_MSG) {
                    if message.is_some() {
                        let mut argv = head.clone();
                        argv.extend([
                            "--hook-stage".to_owned(),
                            COMMIT_MSG.to_owned(),
                            "--commit-msg-filename".to_owned(),
                            arg_of(&message_file),
                        ]);
                        runs.push(HookRun {
                            label: format!("{label}, {COMMIT_MSG}"),
                            argv,
                            env: Vec::new(),
                        });
                    } else {
                        no_message = true;
                    }
                }
            }
            Setup::Lefthook { config: file } => {
                let Some(program) = program else {
                    continue;
                };
                runs.push(HookRun {
                    label: format!("{label}, {PRE_COMMIT}"),
                    argv: vec![program.clone(), "run".to_owned(), PRE_COMMIT.to_owned()],
                    env: Vec::new(),
                });
                let text = std::fs::read_to_string(config.join(file)).unwrap_or_default();
                if text.contains(COMMIT_MSG) {
                    if message.is_some() {
                        runs.push(HookRun {
                            label: format!("{label}, {COMMIT_MSG}"),
                            argv: vec![
                                program,
                                "run".to_owned(),
                                COMMIT_MSG.to_owned(),
                                arg_of(&message_file),
                            ],
                            env: Vec::new(),
                        });
                    } else {
                        no_message = true;
                    }
                }
            }
            Setup::Husky { hooks } | Setup::HooksPath { hooks, .. } => {
                let husky = matches!(setup, Setup::Husky { .. });
                let folder = match setup {
                    Setup::HooksPath { folder, .. } => config.join(folder),
                    _ => config.join(HUSKY_DIR),
                };
                let mut hook_env = Vec::new();
                if husky {
                    // husky 8's scripts source its helper, which `husky install` writes.
                    let helper = folder.join("_").join("husky.sh");
                    if !helper.exists() {
                        std::fs::create_dir_all(folder.join("_"))?;
                        std::fs::write(&helper, "")?;
                    }
                    let mut path = vec![work.join("node_modules").join(".bin")];
                    path.extend(std::env::split_paths(&var(env, "PATH").unwrap_or_default()));
                    if let Ok(joined) = std::env::join_paths(path) {
                        hook_env.push(("PATH".to_owned(), joined.to_string_lossy().into_owned()));
                    }
                }
                for hook in [PRE_COMMIT, COMMIT_MSG] {
                    if !hooks.iter().any(|h| h == hook) {
                        continue;
                    }
                    let script = folder.join(hook);
                    let Ok(bytes) = std::fs::read(&script) else {
                        continue;
                    };
                    if hook == COMMIT_MSG && message.is_none() {
                        no_message = true;
                        continue;
                    }
                    let mut words = interpreter(&bytes);
                    let Some(program) = find_tool(&words[0], env) else {
                        let m = Missing {
                            what: format!("`{}`", words[0]),
                            needed_by: label.clone(),
                            how: interpreter_hint(&words[0]),
                        };
                        add_missing(m, &mut missing);
                        continue;
                    };
                    words[0] = program.to_string_lossy().into_owned();
                    words.push(arg_of(&script));
                    if hook == COMMIT_MSG {
                        words.push(arg_of(&message_file));
                    }
                    runs.push(HookRun {
                        label: format!("{label}, {hook}"),
                        argv: words,
                        env: hook_env.clone(),
                    });
                }
            }
        }
    }
    if !missing.is_empty() {
        let mut lines = vec![format!(
            "check hooks ran no hook: what the repository's hooks need isn't installed on \
             {member}, and the check has no network to fetch it."
        )];
        for m in &missing {
            lines.push(format!(
                "- {} isn't installed on {member}; {} needs it: {}.",
                m.what, m.needed_by, m.how
            ));
        }
        return Ok(Prepared::Done(false, lines.join("\n")));
    }
    if no_message {
        notes.push(
            "The commit-msg hooks didn't run: this run has no commit message for them.".to_owned(),
        );
    }
    if runs.is_empty() {
        return Ok(Prepared::Done(
            true,
            format!(
                "Nothing to run: {} has no pre-commit or commit-msg hook.",
                found
                    .ready
                    .iter()
                    .map(|r| label(&r.setup))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    if let Err(why) = isolated {
        let mut lines = vec![format!(
            "check hooks ran no hook: {member} can't run the repository's hooks isolated, with \
             no network and writing only in the check's scratch folder ({why}). A hook is the \
             repository's code, so the check runs it nowhere else. The hooks it found:"
        )];
        lines.extend(runs.iter().map(|hook| format!("- {}", hook.label)));
        lines.push(
            "Leave `hooks` out of the step's checks on this worker; Connect and `proofkin \
             doctor` still say which hook setup the repository has."
                .to_owned(),
        );
        return Ok(Prepared::Done(false, lines.join("\n")));
    }
    // lefthook reads its config, and pre-commit's local script hooks their scripts, from the
    // repository they run in: the copy gets the base commit's.
    let restore: Vec<&str> = found
        .ready
        .iter()
        .flat_map(|r| match &r.setup {
            Setup::Lefthook { .. } => paths(&r.setup, &found.scripts),
            Setup::PreCommit { .. } => found.scripts.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        })
        .collect();
    make_copy(
        &top, &no_hooks, commit, &work, &changed, &deleted, &restore, &config,
    )
    .await?;
    link_node_modules(&top, &work);
    Ok(Prepared::Run { work, runs, notes })
}

/// Changed file `path`, relative to the copy, as an operand no program reads as an option: a
/// name starting with `-` (say `--config=x.yaml`) gets `./` before it, so it names the same
/// file but can't change which config pre-commit runs, or a hook's options.
fn file_operand(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    }
}

/// The pre-commit runs, `head` then `--files` and a list of the `changed` files, as operands
/// (see [`file_operand`]), short enough for one command line.
fn pre_commit_file_runs(head: &[String], changed: &[String]) -> Vec<Vec<String>> {
    let operands: Vec<String> = changed.iter().map(|p| file_operand(p)).collect();
    file_chunks(&operands)
        .into_iter()
        .map(|files| {
            let mut argv = head.to_vec();
            argv.push("--files".to_owned());
            argv.extend(files);
            argv
        })
        .collect()
}

/// `files` in lists short enough for one command line each, without the files a link is.
fn file_chunks(files: &[String]) -> Vec<Vec<String>> {
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut length = 0;
    for file in files {
        if chunks.is_empty() || length + file.len() + 1 > MAX_FILES_TEXT {
            chunks.push(Vec::new());
            length = 0;
        }
        length += file.len() + 1;
        chunks.last_mut().expect("pushed").push(file.clone());
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_setup::PRE_COMMIT_CONFIG;

    /// Runs `git` in `dir` as a person would, with hooks as the repository has them.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn write(dir: &Path, path: &str, text: &str) {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// A repository at `dir` with `files` committed, and its `core.hooksPath` set to
    /// `hooks_path` if given; its commit.
    fn repo_at(dir: &Path, files: &[(&str, &str)], hooks_path: Option<&str>) -> String {
        for (path, text) in files {
            write(dir, path, text);
        }
        git_in(dir, &["init", "-q"]);
        git_in(dir, &["config", "core.autocrlf", "false"]);
        if let Some(folder) = hooks_path {
            git_in(dir, &["config", "core.hooksPath", folder]);
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "--no-verify", "-m", "start"]);
        git_in(dir, &["rev-parse", "HEAD"])
    }

    /// A pre-commit hook that fails when the change stages a file named `bad.txt`.
    const NO_BAD_FILES: &str = "#!/bin/sh\n\
        if git diff --cached --name-only | grep -q bad.txt; then\n\
        \x20 echo \"found a bad file: bad.txt\"\n\
        \x20 exit 1\n\
        fi\n\
        echo \"no bad files\"\n";

    /// Runs the check as on a worker that isolates the hooks: no worker does yet (see
    /// [`isolation`]), so this tests what such a worker would run.
    async fn run_hooks(
        dir: &Path,
        base: &str,
        root: &Path,
        message: Option<&str>,
        timeout: Duration,
        env: &[(String, String)],
    ) -> CheckResult {
        let base = Base { commit: base, root };
        run_with(
            dir,
            Some(base),
            message,
            "devbox",
            timeout,
            env,
            Ok(()),
            |_| {},
        )
        .await
    }

    /// The hook setups the check finds at commit `base` of the repository at `dir`.
    async fn found_setups(dir: &Path, base: &str) -> Vec<Setup> {
        let found = setups(dir, base, worker(&[])).await.unwrap();
        found.ready.into_iter().map(|r| r.setup).collect()
    }

    /// Issue #2523: the hooks of a committed `core.hooksPath` folder run on the step's change:
    /// a failing pre-commit hook fails the check with its output, and passes once the change
    /// passes it. They run on a copy: the step's folder is as it was, and its scratch folder
    /// is gone.
    #[tokio::test]
    async fn a_failing_pre_commit_hook_fails_the_check_with_its_output_and_a_passing_one_passes() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let hook = ".githooks/pre-commit";
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (hook, NO_BAD_FILES)],
            Some(".githooks"),
        );
        assert_eq!(
            found_setups(dir, &base).await,
            vec![Setup::HooksPath {
                folder: ".githooks".into(),
                hooks: vec!["pre-commit".into()],
            }]
        );

        write(dir, "bad.txt", "bad\n");
        let failed = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(!failed.passed, "{}", failed.output);
        assert!(
            failed.output.contains("found a bad file: bad.txt"),
            "{}",
            failed.output
        );
        assert!(
            failed
                .output
                .contains("core.hooksPath (.githooks/), pre-commit: FAILED"),
            "{}",
            failed.output
        );
        assert_eq!(git_in(dir, &["status", "--porcelain"]), "?? bad.txt");

        std::fs::remove_file(dir.join("bad.txt")).unwrap();
        write(dir, "good.txt", "good\n");
        let passed = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(passed.passed, "{}", passed.output);
        assert!(
            passed
                .output
                .contains("core.hooksPath (.githooks/), pre-commit: passed"),
            "{}",
            passed.output
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: a commit-msg hook gets the step's commit message.
    #[tokio::test]
    async fn a_commit_msg_hook_gets_the_steps_commit_message() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let commit_msg = "#!/bin/sh\n\
            if ! head -n 1 \"$1\" | grep -q '^fix: '; then\n\
            \x20 echo \"the subject must start with fix: but is: $(head -n 1 \"$1\")\"\n\
            \x20 exit 1\n\
            fi\n";
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/commit-msg", commit_msg)],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");
        let timeout = Duration::from_secs(120);

        let message = "Change a\n\nTask 1 from boss.";
        let failed = run_hooks(dir, &base, root.path(), Some(message), timeout, &[]).await;
        assert!(!failed.passed, "{}", failed.output);
        assert!(
            failed
                .output
                .contains("the subject must start with fix: but is: Change a"),
            "{}",
            failed.output
        );

        let message = "fix: change a\n\nTask 1 from boss.";
        let passed = run_hooks(dir, &base, root.path(), Some(message), timeout, &[]).await;
        assert!(passed.passed, "{}", passed.output);
        assert!(
            passed
                .output
                .contains("core.hooksPath (.githooks/), commit-msg: passed"),
            "{}",
            passed.output
        );
    }

    /// Issue #2523: the hooks are the base commit's. A step that rewrites a hook script to
    /// pass doesn't make it pass, and a hook setup the step adds (husky's, here, which would
    /// leave a mark) doesn't run.
    #[tokio::test]
    async fn a_hook_config_or_script_the_step_changed_is_not_used_but_the_base_branchs_is() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let marks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/pre-commit", NO_BAD_FILES)],
            Some(".githooks"),
        );
        write(dir, ".githooks/pre-commit", "#!/bin/sh\nexit 0\n");
        let mark = marks.path().join("husky-ran");
        write(
            dir,
            ".husky/pre-commit",
            &format!("#!/bin/sh\necho ran > '{}'\n", arg_of(&mark)),
        );
        write(dir, "bad.txt", "bad\n");

        let result = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("found a bad file: bad.txt"),
            "{}",
            result.output
        );
        assert!(!result.output.contains("husky"), "{}", result.output);
        assert!(!mark.exists(), "the step's husky hook ran");
    }

    /// Issue #2523: a pre-commit config's local `script` hook runs the base commit's script,
    /// not the one the step changed. A stand-in pre-commit prints the script it would run.
    #[tokio::test]
    async fn a_pre_commit_script_hook_runs_the_base_commits_script() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let bin = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let config = "repos:\n\
            - repo: local\n\
            \x20 hooks:\n\
            \x20 - id: lint\n\
            \x20   name: lint\n\
            \x20   entry: ./lint.sh --strict\n\
            \x20   language: script\n";
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (PRE_COMMIT_CONFIG, config),
                ("lint.sh", "echo base lint\n"),
            ],
            None,
        );
        write(dir, "lint.sh", "echo step lint\n");
        write(dir, "a.txt", "b\n");
        #[cfg(windows)]
        write(
            bin.path(),
            "pre-commit.cmd",
            "@type lint.sh\r\n@exit /b 1\r\n",
        );
        #[cfg(unix)]
        write(
            bin.path(),
            "pre-commit",
            "#!/bin/sh\nwhile IFS= read -r line; do echo \"$line\"; done < lint.sh\nexit 1\n",
        );
        let env = [("PATH".to_owned(), bin.path().to_string_lossy().into_owned())];

        let result = run_hooks(
            dir,
            &base,
            root.path(),
            None,
            Duration::from_secs(120),
            &env,
        )
        .await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("echo base lint"),
            "{}",
            result.output
        );
        assert!(!result.output.contains("step lint"), "{}", result.output);
        let kept = std::fs::read_to_string(dir.join("lint.sh")).unwrap();
        assert_eq!(kept, "echo step lint\n");
    }

    /// Issue #2523: a hook that runs too long is stopped at the check's time limit.
    #[tokio::test]
    async fn a_hook_that_runs_too_long_is_stopped_by_the_time_limit() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (".githooks/pre-commit", "#!/bin/sh\nsleep 60\n"),
            ],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");
        let started = Instant::now();
        let result = run_hooks(dir, &base, root.path(), None, Duration::from_secs(3), &[]).await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result
                .stop_reason()
                .is_some_and(|why| why.contains("timed out")),
            "{}",
            result.output
        );
        assert!(
            started.elapsed() < Duration::from_secs(45),
            "{:?}",
            started.elapsed()
        );
    }

    /// Issue #2523: with a tool the hooks need missing (pre-commit here, then the hook
    /// environment its config needs), the check fails without running a hook, naming what is
    /// missing, the member and how to install it.
    #[tokio::test]
    async fn a_missing_hook_tool_fails_the_check_without_running_hooks() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (bin, store, marks) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let dir = repo.path();
        let mark = marks.path().join("hook-ran");
        let marking = format!("#!/bin/sh\necho ran > '{}'\n", arg_of(&mark));
        let config = "repos:\n\
            - repo: https://github.com/pre-commit/pre-commit-hooks\n\
            \x20 rev: v4.6.0\n\
            \x20 hooks:\n\
            \x20   - id: trailing-whitespace\n\
            - repo: local\n\
            \x20 hooks:\n\
            \x20   - id: lint\n\
            \x20     name: lint\n\
            \x20     entry: ./lint.sh\n\
            \x20     language: script\n";
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (PRE_COMMIT_CONFIG, config),
                ("lefthook.yml", "pre-commit:\n  commands: {}\n"),
                (".githooks/pre-commit", &marking),
            ],
            Some(".githooks"),
        );
        assert_eq!(
            found_setups(dir, &base).await,
            vec![
                Setup::PreCommit {
                    config: PRE_COMMIT_CONFIG.into()
                },
                Setup::Lefthook {
                    config: "lefthook.yml".into()
                },
                Setup::HooksPath {
                    folder: ".githooks".into(),
                    hooks: vec!["pre-commit".into()],
                },
            ]
        );
        write(dir, "a.txt", "b\n");
        let path = bin.path().to_string_lossy().into_owned();
        let env = [
            ("PATH".to_owned(), path),
            (
                "PRE_COMMIT_HOME".to_owned(),
                store.path().to_string_lossy().into_owned(),
            ),
        ];
        let timeout = Duration::from_secs(120);

        let result = run_hooks(dir, &base, root.path(), None, timeout, &env).await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "check hooks ran no hook",
            "`pre-commit` isn't installed on devbox; pre-commit (.pre-commit-config.yaml) needs it",
            "pipx install pre-commit",
            "`lefthook` isn't installed on devbox; lefthook (lefthook.yml) needs it",
            "npm install -g lefthook",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert!(!mark.exists(), "a hook ran");

        // pre-commit is there now, but not the hook environment its config names.
        #[cfg(windows)]
        write(bin.path(), "pre-commit.cmd", "@exit /b 0\r\n");
        #[cfg(unix)]
        write(bin.path(), "pre-commit", "#!/bin/sh\nexit 0\n");
        let result = run_hooks(dir, &base, root.path(), None, timeout, &env).await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        assert!(!output.contains("`pre-commit` isn't installed"), "{output}");
        assert!(
            output.contains(
                "the pre-commit hook environment of \
                 `https://github.com/pre-commit/pre-commit-hooks` at `v4.6.0` (hooks \
                 trailing-whitespace) isn't installed on devbox"
            ),
            "{output}"
        );
        assert!(
            output.contains("run `pre-commit install-hooks` in the repository on devbox"),
            "{output}"
        );
        assert!(!output.contains("local hooks"), "{output}");
        assert!(!mark.exists(), "a hook ran");
    }

    /// Issue #2523: where the worker can't isolate the hooks (no network, writes only in the
    /// check's scratch folder), the check finds them but launches none: it fails, naming the
    /// hooks it found and why it ran none, and leaves the step's folder as it was.
    #[tokio::test]
    async fn hooks_are_not_launched_where_the_worker_cannot_isolate_them() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let marks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let mark = marks.path().join("hook-ran");
        let marking = format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", arg_of(&mark));
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (".githooks/pre-commit", &marking),
                (".githooks/commit-msg", &marking),
            ],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");
        let why = isolation().expect_err("no worker isolates the hooks yet");

        let base = Base {
            commit: &base,
            root: root.path(),
        };
        let result = run(
            dir,
            Some(base),
            Some("Change a"),
            "devbox",
            Duration::from_secs(120),
            &[],
            |_| {},
        )
        .await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "check hooks ran no hook: devbox can't run the repository's hooks isolated",
            why.as_str(),
            "- core.hooksPath (.githooks/), pre-commit",
            "- core.hooksPath (.githooks/), commit-msg",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert!(!mark.exists(), "a hook ran");
        assert_eq!(git_in(dir, &["status", "--porcelain"]), "M a.txt");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: scripts only in a clone's `.git/hooks` aren't the repository's hook setup,
    /// so the check doesn't run them.
    #[tokio::test]
    async fn scripts_only_in_a_clones_git_hooks_are_not_run() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let marks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let base = repo_at(dir, &[("a.txt", "a\n")], None);
        let mark = marks.path().join("hook-ran");
        let marking = format!("#!/bin/sh\necho ran > '{}'\nexit 1\n", arg_of(&mark));
        write(dir, ".git/hooks/pre-commit", &marking);
        write(dir, ".git/hooks/commit-msg", &marking);
        write(dir, "a.txt", "b\n");

        let result = run_hooks(
            dir,
            &base,
            root.path(),
            Some("Change a"),
            Duration::from_secs(120),
            &[],
        )
        .await;
        assert!(result.passed, "{}", result.output);
        assert!(
            result.output.starts_with("Nothing to run"),
            "{}",
            result.output
        );
        assert!(!mark.exists(), "a .git/hooks script ran");
    }

    /// Issue #2523: Proofkin's own git operations on a worktree (adding it, committing in it,
    /// a clean checkout for a check) run none of the repository's hooks: not those in the
    /// clone's `.git/hooks`, nor those of the folder its `core.hooksPath` names.
    #[tokio::test]
    async fn proofkins_own_worktree_commits_run_no_repository_hook() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let marks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let names = [
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "post-checkout",
            "reference-transaction",
        ];
        let hook = |folder: &str, name: &str| {
            let mark = marks.path().join(format!("{folder}-{name}"));
            format!("#!/bin/sh\necho ran > '{}'\nexit 1\n", arg_of(&mark))
        };
        let committed: Vec<(String, String)> = names
            .iter()
            .map(|n| (format!(".githooks/{n}"), hook("githooks", n)))
            .collect();
        let mut files: Vec<(&str, &str)> = vec![("a.txt", "a\n")];
        files.extend(committed.iter().map(|(p, t)| (p.as_str(), t.as_str())));
        // Committed first, so the hooks are in place only for Proofkin's operations.
        let base = repo_at(dir, &files, None);
        git_in(dir, &["config", "core.hooksPath", ".githooks"]);
        for name in names {
            write(dir, &format!(".git/hooks/{name}"), &hook("git-hooks", name));
        }

        let wt = crate::worktree::Worktree::create(dir, root.path(), "p2p/boss/hooks")
            .await
            .unwrap();
        write(&wt.path, "b.txt", "b\n");
        let (commit, _) = wt.commit("Add b").await.unwrap();
        assert!(commit.commit.is_some());
        let check = crate::worktree::Worktree::for_check(dir, root.path(), &base)
            .await
            .unwrap();
        drop(check);
        drop(wt);
        let ran: Vec<String> = std::fs::read_dir(marks.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(ran.is_empty(), "hooks ran: {ran:?}");
    }

    /// Issue #2523: the hooks run as the other checks do, without credentials: a token in the
    /// environment the check is given doesn't reach them, while its other variables do.
    #[tokio::test]
    async fn a_hook_runs_without_the_credentials_in_its_environment() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let hook = "#!/bin/sh\n\
            echo \"token=${GH_TOKEN:-none} other=${HOOKS_CHECK_OTHER:-none}\"\n\
            exit 1\n";
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/pre-commit", hook)],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");
        let env = [
            ("GH_TOKEN".to_owned(), "not-for-hooks".to_owned()),
            ("HOOKS_CHECK_OTHER".to_owned(), "given".to_owned()),
        ];

        let result = run_hooks(
            dir,
            &base,
            root.path(),
            None,
            Duration::from_secs(120),
            &env,
        )
        .await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("token=none other=given"),
            "{}",
            result.output
        );
    }

    /// A changed file named like an option stays a file name in pre-commit's arguments: it
    /// can't replace the base commit's config with one the step wrote, or add an option.
    #[test]
    fn an_option_like_changed_file_cannot_change_pre_commits_config() {
        let head: Vec<String> = ["pre-commit", "run", "--config", "/scratch/base.yaml"]
            .map(str::to_owned)
            .to_vec();
        let changed: Vec<String> = ["--config=evil.yaml", "--c=evil.yaml", "-v", "src/a.rs"]
            .map(str::to_owned)
            .to_vec();

        let runs = pre_commit_file_runs(&head, &changed);

        assert_eq!(runs.len(), 1);
        let argv = &runs[0];
        assert_eq!(&argv[..head.len()], &head[..]);
        assert_eq!(
            &argv[head.len()..],
            [
                "--files",
                "./--config=evil.yaml",
                "./--c=evil.yaml",
                "./-v",
                "src/a.rs"
            ]
        );
        assert_eq!(
            argv.iter().filter(|a| a.starts_with('-')).count(),
            2,
            "only --config and --files are options: {argv:?}"
        );
    }
}
