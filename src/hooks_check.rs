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
//! - takes their config, and every repository script their hooks run (see
//!   [`hook_setup::scripts`]) and the shell scripts those run in turn (see
//!   [`hook_setup::script_runs`]), from that commit's tree into the copy, never from the step's
//!   worktree, so a hook config or script the step changed never runs. A script they run that
//!   is missing on the base branch fails the check before any hook runs; so does a lefthook
//!   setup whose scripts it can't find that way (see [`hook_setup::lefthook_unsupported`]);
//! - runs them on a copy: a repository of its own with that commit checked out and the step's
//!   changes on it, staged, so they never change the step's work. They run as programs, never
//!   through git as git hooks: pre-commit on the files the step changed (each passed as a file
//!   name, never an option: see [`file_operand`]), commit-msg on the step's commit message.
//!   pre-commit gets a scratch cache seeded from the worker's, so the worker's is never
//!   written. A hook that rewrites files, or adds one git doesn't ignore, fails the check, and
//!   the copy is reset after each hook, every file it added removed. Git reads the copy, once
//!   hooks ran there, only in their sandbox;
//! - first checks that what they need is installed, as [`crate::hook_setup`] checks it (pre-commit
//!   and the hook environments its config needs, lefthook, Node for husky), and the scripts'
//!   shell: checks have no network to fetch them. If anything is missing, it fails without
//!   running a hook, reporting it as missing on the worker, apart from any hook failure, with
//!   the command that sets it up. What is found missing only while the hooks run is reported
//!   the same way;
//! - runs them only in an OS sandbox that isolates them: no network, and writes only in the
//!   check's scratch folder, which holds the copy, their temp and cache folders and
//!   pre-commit's scratch cache; the rest, the worker's pre-commit cache among it, they can
//!   only read (see [`isolation`]). That is Bubblewrap on Linux and Seatbelt on macOS. A worker
//!   with none (Windows, or Linux without Bubblewrap) launches no hook: it fails, saying which
//!   hooks it found and why it ran none.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::evidence::{CheckOptions, CheckProgress, CheckResult};
use crate::hook_setup::{self, GitTree, HUSKY_DIR, Readiness, Script, Setup};
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::spec::HOOKS;

/// How much of the check's output its result keeps.
const OUTPUT_KEPT: usize = 8_000;
/// How much of a failed hook's output the result keeps.
const RUN_KEPT: usize = 3_000;
/// The longest list of files one pre-commit run gets: a command line has a length limit.
const MAX_FILES_TEXT: usize = 6_000;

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

/// The paths of the base commit's tree `setup` reads its config or runs scripts from, besides
/// the scripts its hooks run (see [`hook_setup::scripts`]); a lefthook setup's are `lefthook`
/// (see [`hook_setup::lefthook_paths`]).
fn paths<'a>(setup: &'a Setup, lefthook: &'a [String]) -> Vec<&'a str> {
    match setup {
        Setup::PreCommit { config } => vec![config.as_str()],
        Setup::Husky { .. } => vec![HUSKY_DIR],
        Setup::Lefthook { .. } => lefthook.iter().map(String::as_str).collect(),
        Setup::HooksPath { folder, .. } => vec![folder.as_str()],
    }
}

/// The hook setups of the commit a step started from, as [`crate::hook_setup`] finds them.
pub(crate) struct Found {
    /// Each setup, and what this worker has of what it needs.
    pub(crate) ready: Vec<Readiness>,
    /// The repository files their hooks run as a command or script, each with the setup that
    /// runs it, as the check's result names it.
    pub(crate) scripts: Vec<(String, Script)>,
    /// The paths a lefthook setup reads its config or runs scripts from (see
    /// [`hook_setup::lefthook_paths`]); empty without one.
    pub(crate) lefthook: Vec<String>,
    /// Why the check can't take a lefthook setup from the base commit, if it can't (see
    /// [`hook_setup::lefthook_unsupported`]).
    pub(crate) lefthook_unsupported: Vec<String>,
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
        let scripts = setups
            .iter()
            .flat_map(|setup| {
                let label = label(setup);
                let scripts = hook_setup::scripts(setup, &tree);
                scripts
                    .into_iter()
                    .map(move |script| (label.clone(), script))
            })
            .collect();
        let (lefthook, lefthook_unsupported) =
            if setups.iter().any(|s| matches!(s, Setup::Lefthook { .. })) {
                (
                    hook_setup::lefthook_paths(&tree),
                    hook_setup::lefthook_unsupported(&tree),
                )
            } else {
                (Vec::new(), Vec::new())
            };
        let ready = hook_setup::check(setups, &tree, &worker);
        Ok(Found {
            ready,
            scripts,
            lefthook,
            lefthook_unsupported,
        })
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
    output_of(git_command(dir, no_hooks, args), args).await
}

/// The output of `cmd`, git with arguments `args`, which must succeed.
async fn output_of(mut cmd: tokio::process::Command, args: &[&str]) -> Result<Vec<u8>> {
    let out = cmd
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

/// Git in the copy, once hooks ran there: the copy, its `.git` among it, is the hooks' to
/// write, so a filter or other program its config may now name must not run outside the
/// sandbox they ran in.
struct CopyGit<'a> {
    sandbox: &'a Sandbox,
    scratch: &'a Path,
    work: &'a Path,
    no_hooks: &'a Path,
}

impl CopyGit<'_> {
    /// `git <args>` in the copy, in the sandbox.
    async fn run(&self, args: &[&str]) -> Result<String> {
        let plain = git_command(self.work, Some(self.no_hooks), args);
        let plain = plain.as_std();
        let argv: Vec<String> = std::iter::once(plain.get_program())
            .chain(plain.get_args())
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let wrapped = self.sandbox.wrap(&argv, self.scratch, self.work);
        let mut cmd = tokio::process::Command::new(&wrapped[0]);
        cmd.args(&wrapped[1..])
            .current_dir(self.work)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for (key, value) in plain.get_envs() {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
        let out = output_of(cmd, args).await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// The paths `git ls-files <args>` lists, NUL-separated.
    async fn listed(&self, args: &[&str]) -> Result<Vec<String>> {
        let mut all = vec!["ls-files", "-z"];
        all.extend(args);
        let listed = self.run(&all).await?;
        Ok(listed
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .collect())
    }
}

/// The files and folders in the copy git doesn't track, ignored ones too: a folder git
/// doesn't track is listed alone, ending in `/`.
const UNTRACKED: [&str; 2] = ["--others", "--directory"];
/// Those git doesn't ignore.
const UNTRACKED_NOT_IGNORED: [&str; 3] = ["--others", "--directory", "--exclude-standard"];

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

/// Writes `paths` (files or folders) of commit `commit`'s tree into folder `into`, from git's
/// objects: links and submodules are left out, and a path the tree hasn't is skipped.
async fn materialize(
    top: &Path,
    no_hooks: &Path,
    commit: &str,
    paths: &[&str],
    into: &Path,
) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", commit, "--"];
    args.extend(paths);
    let listing = git(top, Some(no_hooks), &args).await?;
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
            let mode = if mode == "100755" { 0o755 } else { 0o644 };
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(mode))?;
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
        let to = work.join(path);
        remove(&to)?;
        let base = config.join(path);
        if base.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&base, &to)?;
        } else if base.is_dir() {
            copy_folder(&base, &to)?;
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

/// What the result says of `missing`, which the hooks need on member `member`: apart from the
/// hooks' own failures, since no change to the step's code fixes it.
fn missing_report(member: &str, missing: &[Missing]) -> String {
    let mut lines = vec![format!(
        "Missing on this worker ({member}): what the repository's hooks need isn't set up \
         here, and the check has no network to fetch it. This isn't a fault in the step's \
         code: don't change the code for it. Set it up on {member}, or leave `hooks` out of \
         the step's checks."
    )];
    for m in missing {
        lines.push(format!(
            "- {} is missing on this worker; {} needs it. To set it up: {}.",
            m.what, m.needed_by, m.how
        ));
    }
    lines.join("\n")
}

/// How to set up the hook environments pre-commit config `file` of the base commit `commit`
/// names, on member `member`.
fn install_hooks(file: &str, commit: &str, member: &str) -> String {
    let short: String = commit.chars().take(12).collect();
    format!(
        "run `pre-commit install-hooks --config {file}` with network access in the \
         repository's clone on {member}, with the base branch's commit `{short}` checked out, \
         so pre-commit's cache gets the environments the base branch's config names"
    )
}

/// Why a hook run that failed with `output` and `exit_code` failed on what this worker lacks,
/// not on the step's change, if it did: pre-commit stopped installing a hook environment its
/// cache doesn't have (it exits 3 on such an error), or found no program a hook runs, or the
/// shell found none (exit 127).
fn missing_at_run(output: &str, exit_code: Option<i32>) -> Option<&'static str> {
    if output.contains("environment for ")
        && (exit_code == Some(3) || output.contains("An unexpected error has occurred"))
    {
        Some("a pre-commit hook environment (not in pre-commit's cache)")
    } else if output.contains("Executable `") && output.contains("` not found") {
        Some("a program a pre-commit hook runs")
    } else if exit_code == Some(127) {
        Some("a program the hook runs (the shell exited 127: command not found)")
    } else {
        None
    }
}

/// The files hooks changed in the copy whose staged change has tree `tree`, and where git
/// listed `before` as untracked (see [`UNTRACKED`]) before they ran: those changed since it
/// was staged, those its index changed, and new ones git doesn't ignore.
async fn rewritten(copy: &CopyGit<'_>, tree: &str, before: &[String]) -> Result<Vec<String>> {
    let mut files: Vec<String> = Vec::new();
    for args in [
        vec!["diff", "--name-only", "--no-renames", "--no-ext-diff", "-z"],
        vec![
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            tree,
        ],
    ] {
        let listed = copy.run(&args).await?;
        for file in listed.split('\0').filter(|f| !f.is_empty()) {
            if !files.iter().any(|f| f == file) {
                files.push(file.to_owned());
            }
        }
    }
    for file in copy.listed(&UNTRACKED_NOT_IGNORED).await? {
        if !before.contains(&file) && !files.contains(&file) {
            files.push(file);
        }
    }
    Ok(files)
}

/// Puts the copy back to the staged change with tree `tree` (its index and tracked files,
/// when `changed`), and removes every file and folder git doesn't track that wasn't there
/// before the hooks ran (`before`, see [`UNTRACKED`]), for the next hook.
async fn reset_copy(
    copy: &CopyGit<'_>,
    tree: &str,
    before: &[String],
    changed: bool,
) -> Result<()> {
    if changed {
        copy.run(&["read-tree", tree]).await?;
        copy.run(&["checkout-index", "-a", "-f"]).await?;
    }
    for added in copy.listed(&UNTRACKED).await? {
        let path = added.trim_end_matches('/');
        if !before.contains(&added) && plain_path(path) {
            remove(&copy.work.join(path))?;
        }
    }
    Ok(())
}

/// Gives pre-commit the cache at `to` to write, seeded from this worker's cache at `from`:
/// its database of the hook environments it installed, whose folders stay where they are, in
/// that cache, and are only read. Nothing is written back to `from`.
fn seed_pre_commit_home(from: Option<&Path>, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let Some(entries) = from.and_then(|from| std::fs::read_dir(from).ok()) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".lock" || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        std::fs::copy(entry.path(), to.join(&name))
            .with_context(|| format!("copying {} of pre-commit's cache", entry.path().display()))?;
    }
    Ok(())
}

/// One hook to run: what it is called in the result, the program and arguments it is, and how
/// to set up what it needs if it fails on what this worker lacks (see [`missing_at_run`]).
struct HookRun {
    label: String,
    argv: Vec<String>,
    env: Vec<(String, String)>,
    how: String,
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

/// The OS sandbox the hooks run in on this worker: no network, and writes only in the check's
/// scratch folder, which holds the copy they run on, their temp folder and pre-commit's scratch
/// cache. They can only read everything else, the worker's pre-commit cache among it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Sandbox {
    /// Linux: Bubblewrap, the `bwrap` at this path: a network and process IDs of their own, and
    /// the filesystem read-only but for the scratch folder, with the folders that hold sockets
    /// that would let a hook out hidden, empty and read-only (see [`hidden_folders`]).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Bubblewrap(PathBuf),
    /// macOS: Seatbelt, through the `sandbox-exec` at this path, with [`SEATBELT_PROFILE`].
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Seatbelt(PathBuf),
    /// Tests only: the hooks run as they are, so the runner is tested on any host.
    #[cfg(test)]
    Unconfined,
}

/// What Seatbelt lets a hook do on macOS: anything but use the network, or write outside the
/// scratch folder (`SCRATCH`) and the devices a shell writes to.
const SEATBELT_PROFILE: &str = r##"(version 1)
(allow default)
(deny network*)
(deny file-write*)
(allow file-write*
  (subpath (param "SCRATCH"))
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/dtracehelper")
  (regex #"^/dev/tty")
  (regex #"^/dev/fd/"))
"##;

impl Sandbox {
    /// The program and arguments that run `argv` in this sandbox, in folder `work`, writing
    /// only in folder `scratch`, which holds it.
    fn wrap(&self, argv: &[String], scratch: &Path, work: &Path) -> Vec<String> {
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let mut wrapped = match self {
            Sandbox::Bubblewrap(bwrap) => {
                let absolute = std::path::absolute(scratch).unwrap_or_else(|_| scratch.to_owned());
                // A folder in the scratch folder needs no hiding: the scratch folder's bind
                // would show it again.
                let real = std::fs::canonicalize(scratch).unwrap_or_else(|_| absolute.clone());
                let (hidden, shown) = hidden_folders();
                let hidden: Vec<PathBuf> = hidden
                    .into_iter()
                    .filter(|folder| !folder.starts_with(&real))
                    .collect();
                let scratch = text(&absolute);
                let work = text(&std::path::absolute(work).unwrap_or_else(|_| work.to_owned()));
                let mut words = vec![text(bwrap)];
                words.extend(
                    [
                        "--die-with-parent",
                        "--new-session",
                        "--unshare-net",
                        "--unshare-pid",
                        "--unshare-ipc",
                        "--ro-bind",
                        "/",
                        "/",
                        "--dev",
                        "/dev",
                        "--proc",
                        "/proc",
                    ]
                    .map(str::to_owned),
                );
                // Hidden before the scratch folder's bind, so it stays writable in a hidden
                // folder, and made read-only after it, as the rest is.
                words.extend(hiding_words(&hidden, &shown, run_links));
                words.extend(["--bind", &scratch, &scratch].map(str::to_owned));
                for folder in &hidden {
                    words.extend(["--remount-ro".to_owned(), text(folder)]);
                }
                words.extend(["--chdir", &work, "--"].map(str::to_owned));
                words
            }
            Sandbox::Seatbelt(exec) => {
                // Seatbelt matches paths as the kernel sees them: /var is /private/var.
                let scratch = std::fs::canonicalize(scratch).unwrap_or_else(|_| scratch.to_owned());
                vec![
                    text(exec),
                    "-D".to_owned(),
                    format!("SCRATCH={}", text(&scratch)),
                    "-p".to_owned(),
                    SEATBELT_PROFILE.to_owned(),
                ]
            }
            #[cfg(test)]
            Sandbox::Unconfined => Vec::new(),
        };
        wrapped.extend(argv.iter().cloned());
        wrapped
    }
}

/// The folders Bubblewrap hides from the hooks, each behind an empty tmpfs it then makes
/// read-only (#3362): a read-only bind doesn't stop a connect to a Unix socket, and some
/// sockets would let a hook out of the sandbox. They are the folders that hold those sockets:
/// - /run, and /var/run where it is a folder of its own: the system's D-Bus, systemd, Docker,
///   containerd, Podman and libvirt, WSL's interop with Windows, the secrets containers mount
///   there, and every user's runtime folder;
/// - `$XDG_RUNTIME_DIR`, wherever it is: the session's D-Bus and systemd, Wayland, audio, SSH
///   and GPG agents, editors' servers, and rootless Docker and Podman;
/// - /tmp/.X11-unix (X11) and /mnt/wslg (WSLg's X11, Wayland and audio);
/// - the terminal multiplexers' and editors' folders in /tmp: tmux's (or in `$TMUX_TMPDIR`),
///   screen's (or `$SCREENDIR`), Zellij's and Emacs's, whose servers run what they are sent;
/// - rootless Podman's folders in /tmp, which it uses when the worker has no runtime folder;
/// - the folders of the sockets `$SSH_AUTH_SOCK`, `$DOCKER_HOST` and `$CONTAINER_HOST` name,
///   both where they are named and, through any link, where they really are;
/// - in the home folder, ~/.ssh (SSH's shared connections), ~/.gnupg and `$GNUPGHOME`
///   (gpg-agent), and Docker Desktop's, Colima's, Lima's and Rancher Desktop's folders;
/// - Docker Desktop's folders in WSL's /mnt/wsl;
/// - the Nix and Guix daemons' socket folders, whose daemons build with the network;
/// - LXD's and Incus's folders.
///
/// Each is hidden where it is a folder, under its real path (see [`to_hide`]). Of /run, the
/// sandbox keeps the links directly in it (see [`run_links`]). It shows again, read-only, in
/// a folder it hides that holds them, the drives mounted in /run/media (see [`run_media`])
/// and the home folder, whose files the hooks read; the folders above stay hidden in them.
/// Returns the folders to hide, outer folders first, and those it shows again.
fn hidden_folders() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let mut candidates: Vec<PathBuf> = [
        "/run",
        "/var/run",
        "/tmp/.X11-unix",
        "/mnt/wslg",
        "/tmp/screens",
        "/var/lib/lxd",
        "/var/snap/lxd/common/lxd",
        "/var/lib/incus",
        "/mnt/wsl/docker-desktop",
        "/mnt/wsl/docker-desktop-bind-mounts",
        "/nix/var/nix/daemon-socket",
        "/var/guix/daemon-socket",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    let named = ["XDG_RUNTIME_DIR", "SCREENDIR", "GNUPGHOME"];
    candidates.extend(named.into_iter().filter_map(var));
    if let Some(uid) = user_id() {
        let tmux = format!("tmux-{uid}");
        candidates.extend(var("TMUX_TMPDIR").map(|folder| folder.join(&tmux)));
        let names = [
            tmux,
            format!("zellij-{uid}"),
            format!("emacs{uid}"),
            format!("podman-run-{uid}"),
            format!("storage-run-{uid}"),
        ];
        candidates.extend(names.map(|name| Path::new("/tmp").join(name)));
    }
    let mut sockets: Vec<PathBuf> = var("SSH_AUTH_SOCK").into_iter().collect();
    for name in ["DOCKER_HOST", "CONTAINER_HOST"] {
        let url = std::env::var(name).unwrap_or_default();
        sockets.extend(url.strip_prefix("unix://").map(PathBuf::from));
    }
    // A link at the socket's own name would leave the folder it really is in reachable.
    let real_sockets: Vec<PathBuf> = sockets
        .iter()
        .filter_map(|socket| std::fs::canonicalize(socket).ok())
        .collect();
    candidates.extend(
        sockets
            .iter()
            .chain(&real_sockets)
            .filter_map(|socket| socket.parent().map(Path::to_owned)),
    );
    let home = var("HOME");
    if let Some(home) = &home {
        let folders = [
            ".ssh",
            ".gnupg",
            ".docker/desktop",
            ".docker/run",
            ".colima",
            ".lima",
            ".rd",
        ];
        candidates.extend(folders.map(|folder| home.join(folder)));
    }
    let home = home.and_then(|home| std::fs::canonicalize(home).ok());
    // A relative path from the environment would be found from the agent's own folder.
    let candidates = candidates.into_iter().filter(|folder| folder.is_absolute());
    let mut shown: Vec<PathBuf> = run_media().map(Path::to_owned).into_iter().collect();
    shown.extend(home.clone());
    shown.sort_by_key(|folder| folder.components().count());
    let hidden = to_hide(candidates, home.as_deref(), &shown, |folder| {
        std::fs::canonicalize(folder)
            .ok()
            .filter(|real| real.is_dir())
    });
    (hidden, shown)
}

/// Which of folders `candidates` to hide, each under the real path `real` finds for it, if it
/// is a folder, outer folders first. Never /, /tmp, nor the home folder `home`, whose files
/// (the worker's pre-commit cache among them) the hooks read; and each folder once, none of
/// them in another, which would cover it and fail its remount. The sandbox shows folders
/// `shown` (/run/media and the home folder) again in a folder it hides that holds them, so a
/// folder in one of them isn't hidden with that one: it is hidden on its own, after it.
fn to_hide(
    candidates: impl IntoIterator<Item = PathBuf>,
    home: Option<&Path>,
    shown: &[PathBuf],
    real: impl Fn(&Path) -> Option<PathBuf>,
) -> Vec<PathBuf> {
    // Whether hiding folder `outer` hides `inner`.
    let hides = |outer: &Path, inner: &Path| {
        inner.starts_with(outer)
            && !shown
                .iter()
                .any(|shown| shown != outer && shown.starts_with(outer) && inner.starts_with(shown))
    };
    let mut hidden: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let Some(folder) = real(&candidate) else {
            continue;
        };
        let kept = folder.parent().is_none()
            || folder == Path::new("/tmp")
            || home.is_some_and(|home| folder == home);
        if kept || hidden.iter().any(|h| hides(h, &folder)) {
            continue;
        }
        hidden.retain(|h| !hides(&folder, h));
        hidden.push(folder);
    }
    hidden.sort_by_key(|folder| folder.components().count());
    hidden
}

/// Bubblewrap's arguments that hide folders `hidden`, outer folders first, each behind an
/// empty tmpfs: in /run it makes the links `links` finds there again, and in each hidden
/// folder it shows again, read-only, the folders of `shown` (outer first) that it holds. A
/// folder hidden in a shown one comes after it, so it is hidden again.
fn hiding_words(
    hidden: &[PathBuf],
    shown: &[PathBuf],
    links: impl FnOnce() -> Vec<(String, String)>,
) -> Vec<String> {
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let mut links = Some(links);
    let mut words = Vec::new();
    for folder in hidden {
        words.extend(["--tmpfs".to_owned(), text(folder)]);
        if folder == Path::new("/run") {
            for (target, link) in links.take().map(|links| links()).unwrap_or_default() {
                words.extend(["--symlink".to_owned(), target, link]);
            }
        }
        for inner in shown {
            if inner != folder && inner.starts_with(folder) {
                words.extend(["--ro-bind".to_owned(), text(inner), text(inner)]);
            }
        }
    }
    words
}

/// /run/media, where drives are mounted, if it is a folder: the sandbox shows it again,
/// read-only, in the /run it hides. Drives hold no service's sockets, and may hold the step's
/// folder.
fn run_media() -> Option<&'static Path> {
    let media = Path::new("/run/media");
    std::fs::symlink_metadata(media)
        .is_ok_and(|meta| meta.is_dir())
        .then_some(media)
}

/// The worker's user ID, which tmux, Zellij, Emacs and Podman name their folders in /tmp after.
#[cfg(unix)]
fn user_id() -> Option<u32> {
    // SAFETY: getuid takes nothing, returns a number and can't fail.
    Some(unsafe { libc::getuid() })
}

/// Elsewhere there are no such folders to hide.
#[cfg(not(unix))]
fn user_id() -> Option<u32> {
    None
}

/// The links directly in /run, as (target, link), which the sandbox makes again in its empty
/// /run: NixOS and Guix keep the system's programs behind /run/current-system. A link shows no
/// more than the sandbox shows at its target.
fn run_links() -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir("/run") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
        .filter_map(|entry| {
            let target = std::fs::read_link(entry.path()).ok()?;
            let link = Path::new("/run").join(entry.file_name());
            Some((target.to_str()?.to_owned(), link.to_str()?.to_owned()))
        })
        .collect()
}

/// The OS sandbox this worker runs the hooks in, with no network and writing nowhere but the
/// check's scratch folder, or why it has none. A hook is the repository's code, so the check
/// launches none where they can't be isolated (#2523). The sandbox it finds is kept for the
/// process; where it finds none it looks again next time, so one set up since is used.
fn isolation() -> std::result::Result<Sandbox, String> {
    static FOUND: std::sync::OnceLock<Sandbox> = std::sync::OnceLock::new();
    if let Some(found) = FOUND.get() {
        return Ok(found.clone());
    }
    let found = find_sandbox()?;
    Ok(FOUND.get_or_init(|| found).clone())
}

/// [`isolation`] on Linux: Bubblewrap, if it is installed and can start a sandbox here.
#[cfg(target_os = "linux")]
fn find_sandbox() -> std::result::Result<Sandbox, String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(bwrap) = crate::check_tools::find_program(&path, "bwrap") else {
        return Err(
            "Bubblewrap (`bwrap`), which runs them in a sandbox on Linux, isn't installed: \
             install the `bubblewrap` package"
                .to_owned(),
        );
    };
    try_sandbox(
        Sandbox::Bubblewrap(bwrap),
        "true",
        "Bubblewrap can't start a sandbox here (it needs unprivileged user namespaces)",
    )
}

/// [`isolation`] on macOS: Seatbelt, through `sandbox-exec`.
#[cfg(target_os = "macos")]
fn find_sandbox() -> std::result::Result<Sandbox, String> {
    let exec = PathBuf::from("/usr/bin/sandbox-exec");
    if !exec.is_file() {
        return Err("macOS's `sandbox-exec`, which runs them in a sandbox, isn't there".to_owned());
    }
    try_sandbox(
        Sandbox::Seatbelt(exec),
        "/usr/bin/true",
        "`sandbox-exec` can't start a sandbox here",
    )
}

/// [`isolation`] elsewhere: Windows has no OS sandbox the check can run a program in.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn find_sandbox() -> std::result::Result<Sandbox, String> {
    Err(format!(
        "{} has no OS sandbox Proofkin can run them in yet (checks run hooks in Bubblewrap on \
         Linux and Seatbelt on macOS)",
        if cfg!(windows) { "Windows" } else { "this OS" }
    ))
}

/// `sandbox`, if it runs program `program` in the temp folder; else `fails` and what it said.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn try_sandbox(
    sandbox: Sandbox,
    program: &str,
    fails: &str,
) -> std::result::Result<Sandbox, String> {
    let folder = std::env::temp_dir();
    let argv = sandbox.wrap(&[program.to_owned()], &folder, &folder);
    let out = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(&folder)
        .stdin(Stdio::null())
        .output();
    match out {
        Ok(out) if out.status.success() => Ok(sandbox),
        Ok(out) => Err(format!(
            "{fails}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(error) => Err(format!("{fails}: {error}")),
    }
}

/// Runs the `hooks` check in the step's folder `dir`: the pre-commit and commit-msg hooks of
/// the repository's hook setups on the commit the step started from (`base`), on the step's
/// change since and its commit `message`, for at most `timeout`, with the environment
/// variables `env`. `member` is the agent it runs on, which a missing tool's result names.
/// The hooks run in this worker's OS sandbox (see [`isolation`]). Passes, saying so, when there
/// is nothing to run, and fails without launching a hook where the worker has no sandbox.
pub(crate) async fn run(
    dir: &Path,
    base: Option<Base<'_>>,
    message: Option<&str>,
    member: &str,
    timeout: Duration,
    env: &[(String, String)],
    progress: impl FnMut(CheckProgress),
) -> CheckResult {
    let toolchain = Box::pin(crate::toolchain::Versions::probe(dir, "", env)).await;
    let started = Instant::now();
    let slots = crate::check_slots::CheckSlots::for_user();
    // The sandbox's probe counts against the check's time limit too.
    let looking = tokio::task::spawn_blocking(isolation);
    let isolated = match tokio::time::timeout(timeout, looking).await {
        Ok(found) => {
            found.unwrap_or_else(|error| Err(format!("looking for a sandbox failed: {error}")))
        }
        Err(_) => Err("looking for a sandbox took the check's whole time limit".to_owned()),
    };
    let mut result = run_with(
        dir,
        base,
        message,
        member,
        (started, timeout),
        env,
        isolated,
        slots.as_ref(),
        progress,
    )
    .await;
    result.toolchain = toolchain;
    result
}

/// [`run`], started at `limit`'s instant and stopped once its time limit is up, with the hooks
/// running in sandbox `isolated`, or none and why the worker has none, and waiting for their
/// turn in `slots`. Finding and preparing the hooks, and reading what each changed, count
/// against the time limit as running them does.
#[allow(clippy::too_many_arguments)]
async fn run_with(
    dir: &Path,
    base: Option<Base<'_>>,
    message: Option<&str>,
    member: &str,
    limit: (Instant, Duration),
    env: &[(String, String)],
    isolated: std::result::Result<Sandbox, String>,
    slots: std::result::Result<&crate::check_slots::CheckSlots, &anyhow::Error>,
    mut progress: impl FnMut(CheckProgress),
) -> CheckResult {
    let (started, timeout) = limit;
    let deadline = started + timeout;
    let done = |passed: bool, output: String| CheckResult {
        name: HOOKS.to_owned(),
        command: format!("built-in {HOOKS}"),
        exit_code: Some(i32::from(!passed)),
        passed,
        fails_without_change: false,
        timed_out_to_ci: false,
        toolchain: None,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        output: crate::evidence::tail(&crate::redact::redact(&output).0, OUTPUT_KEPT),
        cost: None,
    };
    // As a check that runs out of time says so (see `CheckResult::stop_reason`).
    let timed_out = || CheckResult {
        exit_code: None,
        ..done(false, format!("timed out after {}s", timeout.as_secs()))
    };
    let in_time = tokio::time::Instant::from_std(deadline);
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
    let prepared = tokio::time::timeout_at(
        in_time,
        prepare(dir, &base, message, member, env, &isolated, &scratch.0),
    )
    .await;
    let Ok(prepared) = prepared else {
        return timed_out();
    };
    match prepared {
        Err(error) => done(
            false,
            format!("check hooks could not prepare the hooks: {error:#}"),
        ),
        Ok(Prepared::Done(passed, output)) => done(passed, output),
        Ok(Prepared::Run {
            work,
            no_hooks,
            tree,
            untracked,
            runs,
            sandbox,
            scratch_env,
            mut notes,
        }) => {
            let copy = CopyGit {
                sandbox: &sandbox,
                scratch: &scratch.0,
                work: &work,
                no_hooks: &no_hooks,
            };
            let mut failed = Vec::new();
            let mut lacking: Vec<(Missing, String)> = Vec::new();
            let mut lines = Vec::new();
            for hook in &runs {
                let left = deadline.saturating_duration_since(Instant::now());
                let options = CheckOptions {
                    env: env
                        .iter()
                        .filter(|(key, _)| !is_credential(key))
                        .chain(&scratch_env)
                        .chain(&hook.env)
                        .cloned()
                        .collect(),
                    program: Some(sandbox.wrap(&hook.argv, &scratch.0, &work)),
                    ..CheckOptions::default()
                };
                let (result, _) = crate::evidence::run_check_options(
                    slots,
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
                let output = crate::evidence::tail(result.output.trim_end(), RUN_KEPT);
                // A hook that rewrites files fails: the step's commit doesn't get its changes.
                let read = tokio::time::timeout_at(in_time, rewritten(&copy, &tree, &untracked));
                let changed = match read.await {
                    Err(_) => return timed_out(),
                    Ok(Ok(changed)) => changed,
                    Ok(Err(error)) => {
                        return done(
                            false,
                            format!(
                                "check hooks could not read what {} changed: {error:#}",
                                hook.label
                            ),
                        );
                    }
                };
                let reset = reset_copy(&copy, &tree, &untracked, !changed.is_empty());
                match tokio::time::timeout_at(in_time, reset).await {
                    Err(_) => return timed_out(),
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        return done(
                            false,
                            format!(
                                "check hooks could not undo what {} changed: {error:#}",
                                hook.label
                            ),
                        );
                    }
                }
                let why = (!result.passed)
                    .then(|| missing_at_run(&result.output, result.exit_code))
                    .flatten();
                if let Some(why) = why.filter(|_| changed.is_empty()) {
                    lines.push(format!("- {}: missing on this worker", hook.label));
                    let m = Missing {
                        what: why.to_owned(),
                        needed_by: hook.label.clone(),
                        how: hook.how.clone(),
                    };
                    lacking.push((m, output));
                } else if !changed.is_empty() {
                    let files = changed
                        .iter()
                        .map(|f| format!("`{f}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    lines.push(format!("- {}: FAILED, it rewrote files", hook.label));
                    failed.push(format!(
                        "$ {}\n{output}\nThe hook rewrote {files}. A hook that rewrites files fails \
                         the check, and the step's commit doesn't get its changes: make them in \
                         the step's files.",
                        hook.label
                    ));
                } else if result.passed {
                    lines.push(format!("- {}: passed", hook.label));
                } else {
                    lines.push(format!("- {}: FAILED", hook.label));
                    failed.push(format!("$ {}\n{output}", hook.label));
                }
            }
            let short: String = base.commit.chars().take(12).collect();
            let mut summary = vec![format!(
                "Ran the hooks of the commit the step started from (`{short}`) on a copy of \
                 the step's change:"
            )];
            summary.extend(lines);
            summary.append(&mut notes);
            let mut parts = Vec::new();
            if !failed.is_empty() {
                parts.push(format!(
                    "The hooks failed on the step's change:\n\n{}",
                    failed.join("\n\n")
                ));
            }
            if !lacking.is_empty() {
                let (missing, outputs): (Vec<Missing>, Vec<String>) = lacking.into_iter().unzip();
                let mut part = missing_report(member, &missing);
                for (m, output) in missing.iter().zip(outputs) {
                    part.push_str(&format!("\n\n$ {}\n{output}", m.needed_by));
                }
                parts.push(part);
            }
            let passed = parts.is_empty();
            parts.push(summary.join("\n"));
            done(passed, parts.join("\n\n"))
        }
    }
}

enum Prepared {
    /// The check's outcome, with no hook run.
    Done(bool, String),
    /// The hooks to run in the copy at `work`, whose staged change has tree `tree` and where
    /// git lists `untracked` as untracked (see [`UNTRACKED`]) (git runs there with the empty
    /// hooks folder `no_hooks`), in `sandbox` with the variables `scratch_env` (their temp and
    /// cache folders, in the scratch folder), and notes for the result.
    Run {
        work: PathBuf,
        no_hooks: PathBuf,
        tree: String,
        untracked: Vec<String>,
        runs: Vec<HookRun>,
        sandbox: Sandbox,
        scratch_env: Vec<(String, String)>,
        notes: Vec<String>,
    },
}

/// Finds the hook setups, checks that what they need is installed and that the worker has a
/// sandbox to run them in (`isolated`), and makes the copy and the scratch config they run on,
/// in folder `scratch`.
async fn prepare(
    dir: &Path,
    base: &Base<'_>,
    message: Option<&str>,
    member: &str,
    env: &[(String, String)],
    isolated: &std::result::Result<Sandbox, String>,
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
    if found
        .ready
        .iter()
        .any(|r| matches!(r.setup, Setup::Lefthook { .. }))
        && !found.lefthook_unsupported.is_empty()
    {
        let mut lines = vec![
            "check hooks ran no hook: it reads only lefthook's YAML configs, and the YAML files \
             they name in `extends`, for the scripts their hooks run, which it takes from the \
             base branch; lefthook could run a script the step changed through the base \
             branch's lefthook config:"
                .to_owned(),
        ];
        lines.extend(
            found
                .lefthook_unsupported
                .iter()
                .map(|why| format!("- {why}")),
        );
        lines.push(
            "Use YAML configs that extend files by name, or leave `hooks` out of the step's \
             checks."
                .to_owned(),
        );
        return Ok(Prepared::Done(false, lines.join("\n")));
    }
    let config = scratch.join("config");
    std::fs::create_dir_all(&config)?;
    for ready in &found.ready {
        let paths = paths(&ready.setup, &found.lefthook);
        materialize(&top, &no_hooks, commit, &paths, &config).await?;
    }
    // The repository files the hooks run: the base commit's, never the step's. One the step
    // has but the base commit hasn't fails the check, rather than running the step's copy.
    // A shell script among them runs others in turn: `sh scripts/outer.sh` runs what the base
    // commit's `scripts/outer.sh` runs.
    let mut scripts: Vec<(String, Script)> = found.scripts.clone();
    let mut on_base: Vec<String> = Vec::new();
    let mut not_on_base: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    while at < scripts.len() {
        let (label, script) = scripts[at].clone();
        at += 1;
        let path = script.path.as_str();
        if on_base.iter().any(|p| p == path) || not_on_base.iter().any(|(_, p)| p == path) {
            continue;
        }
        materialize(&top, &no_hooks, commit, &[path], &config).await?;
        let file = config.join(path);
        if file.is_file() {
            on_base.push(path.to_owned());
            let text = String::from_utf8_lossy(&std::fs::read(&file)?).into_owned();
            for runs in hook_setup::script_runs(path, &text) {
                if !scripts.iter().any(|(_, s)| s.path == runs) {
                    let script = Script {
                        path: runs,
                        required: false,
                    };
                    scripts.push((label.clone(), script));
                }
            }
        } else if script.required || changed.iter().any(|c| c == path) {
            not_on_base.push((label, path.to_owned()));
        }
    }
    if !not_on_base.is_empty() {
        let short: String = commit.chars().take(12).collect();
        let mut lines = vec![format!(
            "check hooks ran no hook: the base branch's hooks run scripts that are missing on \
             the base branch (commit `{short}`). The check runs only the base branch's hook \
             scripts, never the step's copies, so a script must be committed to the base \
             branch before its hook can run:"
        )];
        for (label, path) in &not_on_base {
            lines.push(format!(
                "- `{path}`, which {label} runs, is missing on the base branch"
            ));
        }
        return Ok(Prepared::Done(false, lines.join("\n")));
    }
    let work = scratch.join("work");
    let message_file = scratch.join("COMMIT_EDITMSG");
    if let Some(message) = message {
        std::fs::write(&message_file, format!("{}\n", message.trim_end()))?;
    }
    let mut missing: Vec<Missing> = Vec::new();
    let mut runs = Vec::new();
    let mut notes = Vec::new();
    // pre-commit writes its cache's database on every run: it gets a scratch cache seeded from
    // this worker's (see [`seed_pre_commit_home`]), and writes no Python bytecode into the
    // environments it reads there.
    let pre_commit_home = scratch.join("pre-commit-home");
    let pre_commit_env = vec![
        (
            "PRE_COMMIT_HOME".to_owned(),
            pre_commit_home.to_string_lossy().into_owned(),
        ),
        ("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned()),
    ];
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
        // Whatever else a hook lacks at run time: a program it runs, or pre-commit's
        // environments.
        let how = match setup {
            Setup::PreCommit { config: file } => install_hooks(file, commit, member),
            _ => format!("install the program the hook runs on {member} and put it on its PATH"),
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
                how: how.clone(),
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
                        env: pre_commit_env.clone(),
                        how: how.clone(),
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
                            env: pre_commit_env.clone(),
                            how: how.clone(),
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
                    how: how.clone(),
                });
                // Its commit-msg hook may be in a local config or one it extends.
                let text: String = found
                    .lefthook
                    .iter()
                    .chain(std::iter::once(file))
                    .filter_map(|path| std::fs::read_to_string(config.join(path)).ok())
                    .collect();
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
                            how: how.clone(),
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
                        how: how.clone(),
                    });
                }
            }
        }
    }
    if !missing.is_empty() {
        let output = format!(
            "check hooks ran no hook.\n{}",
            missing_report(member, &missing)
        );
        return Ok(Prepared::Done(false, output));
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
    let sandbox = match isolated {
        Ok(sandbox) => sandbox.clone(),
        Err(why) => {
            let mut lines = vec![format!(
                "check hooks ran no hook: {member} can't run the repository's hooks isolated, \
                 with no network and writing only in the check's scratch folder ({why}). A hook \
                 is the repository's code, so the check runs it nowhere else. The hooks it found:"
            )];
            lines.extend(runs.iter().map(|hook| format!("- {}", hook.label)));
            lines.push(
                "Set up the sandbox on this worker, or leave `hooks` out of the step's checks \
                 on it; Connect and `proofkin doctor` still say which hook setup the repository \
                 has."
                    .to_owned(),
            );
            return Ok(Prepared::Done(false, lines.join("\n")));
        }
    };
    // Their temp, cache and runtime folders are the scratch folder's: the sandbox lets them
    // write nowhere else, and hides the worker's runtime folder (see `hidden_folders`).
    let temp = scratch.join("tmp");
    let cache = scratch.join("cache");
    let runtime = scratch.join("run");
    for folder in [&temp, &cache, &runtime] {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("creating {}", folder.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} private", runtime.display()))?;
    }
    let temp = temp.to_string_lossy().into_owned();
    let mut scratch_env: Vec<(String, String)> = ["TMPDIR", "TMP", "TEMP"]
        .iter()
        .map(|name| ((*name).to_owned(), temp.clone()))
        .collect();
    scratch_env.push((
        "XDG_CACHE_HOME".to_owned(),
        cache.to_string_lossy().into_owned(),
    ));
    scratch_env.push((
        "XDG_RUNTIME_DIR".to_owned(),
        runtime.to_string_lossy().into_owned(),
    ));
    // lefthook reads its config, and hooks run the repository's scripts, from the repository
    // they run in: the copy gets the base commit's, and none the base commit hasn't.
    let mut restore: Vec<&str> = found
        .ready
        .iter()
        .filter(|r| matches!(r.setup, Setup::Lefthook { .. }))
        .flat_map(|r| paths(&r.setup, &found.lefthook))
        .collect();
    restore.extend(on_base.iter().map(String::as_str));
    make_copy(
        &top, &no_hooks, commit, &work, &changed, &deleted, &restore, &config,
    )
    .await?;
    link_node_modules(&top, &work);
    let tree = git(&work, Some(&no_hooks), &["write-tree"]).await?;
    let mut list = vec!["ls-files", "-z"];
    list.extend(UNTRACKED);
    let untracked = git(&work, Some(&no_hooks), &list).await?;
    let untracked = untracked
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    if found
        .ready
        .iter()
        .any(|r| matches!(r.setup, Setup::PreCommit { .. }))
    {
        seed_pre_commit_home(worker(env).pre_commit_home.as_deref(), &pre_commit_home)?;
    }
    Ok(Prepared::Run {
        work,
        no_hooks,
        tree: tree.trim().to_owned(),
        untracked,
        runs,
        sandbox,
        scratch_env,
        notes,
    })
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

    /// Runs the check with its hooks unconfined, as a sandbox would run them (see
    /// [`isolation`]), so the runner is tested on any host. The hooks get a check queue of
    /// their own: the machine's, which its agents' checks share, could make them wait past a
    /// test's time limit.
    async fn run_hooks(
        dir: &Path,
        base: &str,
        root: &Path,
        message: Option<&str>,
        timeout: Duration,
        env: &[(String, String)],
    ) -> CheckResult {
        run_hooks_in(
            Ok(Sandbox::Unconfined),
            dir,
            base,
            root,
            message,
            timeout,
            env,
        )
        .await
    }

    /// [`run_hooks`], in sandbox `isolated`, or with none and why.
    async fn run_hooks_in(
        isolated: std::result::Result<Sandbox, String>,
        dir: &Path,
        base: &str,
        root: &Path,
        message: Option<&str>,
        timeout: Duration,
        env: &[(String, String)],
    ) -> CheckResult {
        let base = Base { commit: base, root };
        let home = tempfile::tempdir().unwrap();
        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        run_with(
            dir,
            Some(base),
            message,
            "devbox",
            (Instant::now(), timeout),
            env,
            isolated,
            Ok(&slots),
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

    /// Issue #2523: the repository scripts a hook runs are the base commit's: a hook script
    /// the step changed isn't what runs. A script a hook runs that the base branch doesn't
    /// have fails the check, saying so, rather than running the step's copy; so does a
    /// pre-commit `language: script` entry missing there.
    #[tokio::test]
    async fn a_hook_script_the_step_changed_is_not_used_and_one_missing_on_the_base_branch_fails_the_check()
     {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (".githooks/pre-commit", "#!/bin/sh\nsh scripts/lint.sh\n"),
                (
                    "scripts/lint.sh",
                    "#!/bin/sh\necho \"base lint failed\"\nexit 1\n",
                ),
            ],
            Some(".githooks"),
        );
        write(
            dir,
            "scripts/lint.sh",
            "#!/bin/sh\necho \"step lint\"\nexit 0\n",
        );
        write(dir, "a.txt", "b\n");
        let timeout = Duration::from_secs(120);

        let result = run_hooks(dir, &base, root.path(), None, timeout, &[]).await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("base lint failed"),
            "{}",
            result.output
        );
        assert!(!result.output.contains("step lint"), "{}", result.output);
        let kept = std::fs::read_to_string(dir.join("scripts/lint.sh")).unwrap();
        assert!(kept.contains("step lint"), "{kept}");

        // The base branch's hooks run scripts it doesn't have: one the step adds, and a
        // pre-commit script entry.
        let (repo, marks) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let config = "repos:\n\
            - repo: local\n\
            \x20 hooks:\n\
            \x20 - id: check\n\
            \x20   name: check\n\
            \x20   entry: ./tools/check.sh\n\
            \x20   language: script\n";
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (PRE_COMMIT_CONFIG, config),
                (".githooks/pre-commit", "#!/bin/sh\n./scripts/new.sh\n"),
            ],
            Some(".githooks"),
        );
        let mark = marks.path().join("new-ran");
        write(
            dir,
            "scripts/new.sh",
            &format!("#!/bin/sh\necho ran > '{}'\n", arg_of(&mark)),
        );
        let result = run_hooks(dir, &base, root.path(), None, timeout, &[]).await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "check hooks ran no hook: the base branch's hooks run scripts that are missing on \
             the base branch",
            "- `scripts/new.sh`, which core.hooksPath (.githooks/) runs, is missing on the base \
             branch",
            "- `tools/check.sh`, which pre-commit (.pre-commit-config.yaml) runs, is missing on \
             the base branch",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert!(!mark.exists(), "the step's script ran");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: lefthook reads its config from the copy it runs in, which has only the base
    /// commit's: a config the step adds under a name lefthook reads first isn't there, and a
    /// file the base config extends, and a script its `run` names, are the base commit's. A
    /// stand-in lefthook prints the files it would read.
    #[tokio::test]
    async fn a_lefthook_config_the_step_adds_or_extends_is_not_used_but_the_base_branchs_is() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let bin = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (".config/lefthook.yml", "extends:\n  - hooks/extra.yml\n"),
                (
                    "hooks/extra.yml",
                    "# base-extends\npre-commit:\n  commands:\n    lint:\n      run: \
                     ./scripts/lint.sh\n",
                ),
                ("scripts/lint.sh", "echo base-lint\n"),
            ],
            None,
        );
        assert_eq!(
            found_setups(dir, &base).await,
            vec![Setup::Lefthook {
                config: ".config/lefthook.yml".into()
            }]
        );
        write(dir, "lefthook.yml", "# step-config\n");
        write(dir, "hooks/extra.yml", "# step-extends\npre-commit: {}\n");
        write(dir, "scripts/lint.sh", "echo step-lint\n");
        write(dir, "a.txt", "b\n");
        #[cfg(windows)]
        write(
            bin.path(),
            "lefthook.cmd",
            "@type lefthook.yml 2>nul\r\n\
             @type hooks\\extra.yml\r\n\
             @type scripts\\lint.sh\r\n\
             @exit /b 1\r\n",
        );
        #[cfg(unix)]
        write(
            bin.path(),
            "lefthook",
            "#!/bin/sh\ncat lefthook.yml hooks/extra.yml scripts/lint.sh 2> /dev/null\nexit 1\n",
        );
        // The stand-in comes first; the programs it runs, `cat` among them, stay on the PATH.
        let mut path = vec![bin.path().to_path_buf()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let path = std::env::join_paths(path).unwrap();
        let env = [("PATH".to_owned(), path.to_string_lossy().into_owned())];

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
        let output = &result.output;
        for said in [
            "lefthook (.config/lefthook.yml), pre-commit: FAILED",
            "base-extends",
            "base-lint",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        for step in ["step-config", "step-extends", "step-lint"] {
            assert!(!output.contains(step), "{step:?} in {output}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("lefthook.yml")).unwrap(),
            "# step-config\n"
        );
    }

    /// Issue #2523: a hook that rewrites a file (a formatter, say) fails the check even when it
    /// exits 0, naming the file, and the step's files keep the step's version.
    #[tokio::test]
    async fn a_hook_that_rewrites_files_fails_the_check_and_leaves_the_steps_files_as_they_were() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (
                    ".githooks/pre-commit",
                    "#!/bin/sh\necho formatted >> a.txt\nexit 0\n",
                ),
            ],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");

        let result = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "core.hooksPath (.githooks/), pre-commit: FAILED, it rewrote files",
            "The hook rewrote `a.txt`. A hook that rewrites files fails the check",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "b\n");
    }

    /// Issue #2523: a file a hook adds fails the check like a file it rewrites, unless git
    /// ignores it, and is gone before the next hook runs, whether the hook staged it or not.
    #[tokio::test]
    async fn files_a_hook_adds_fail_the_check_unless_ignored_and_are_gone_before_the_next_hook() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (".gitignore", "*.log\n"),
                (
                    ".githooks/pre-commit",
                    "#!/bin/sh\n\
                     echo x > new.txt\n\
                     echo x > staged.txt\n\
                     git add staged.txt\n\
                     echo x > hook.log\n\
                     exit 0\n",
                ),
                (
                    ".githooks/commit-msg",
                    "#!/bin/sh\n\
                     for f in new.txt staged.txt hook.log; do\n\
                     \x20 if [ -e \"$f\" ]; then echo \"left $f\"; fi\n\
                     done\n\
                     echo checked\n\
                     exit 1\n",
                ),
            ],
            Some(".githooks"),
        );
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
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "core.hooksPath (.githooks/), pre-commit: FAILED, it rewrote files",
            "The hook rewrote `staged.txt`, `new.txt`.",
            "core.hooksPath (.githooks/), commit-msg: FAILED",
            "checked",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert!(!output.contains("`hook.log`"), "{output}");
        assert!(!output.contains("left "), "{output}");
        assert_eq!(git_in(dir, &["status", "--porcelain"]), "M a.txt");
    }

    /// Issue #2523: a script a hook runs through another shell script, or after setting
    /// variables, is the base commit's too, not the step's.
    #[tokio::test]
    async fn a_script_a_hook_runs_through_another_shell_script_is_the_base_branchs() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (
                    ".githooks/pre-commit",
                    "#!/bin/sh\nCI=1 sh scripts/outer.sh\n",
                ),
                ("scripts/outer.sh", "#!/bin/sh\nsh scripts/inner.sh\n"),
                (
                    "scripts/inner.sh",
                    "#!/bin/sh\necho \"base inner failed\"\nexit 1\n",
                ),
            ],
            Some(".githooks"),
        );
        write(
            dir,
            "scripts/inner.sh",
            "#!/bin/sh\necho \"step inner\"\nexit 0\n",
        );
        write(dir, "a.txt", "b\n");

        let result = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("base inner failed"),
            "{}",
            result.output
        );
        assert!(!result.output.contains("step inner"), "{}", result.output);
    }

    /// Issue #2523: a lefthook setup with a config the check doesn't read for the scripts its
    /// hooks run (TOML here) fails the check without running a hook, naming it.
    #[tokio::test]
    async fn a_lefthook_setup_whose_scripts_the_check_cannot_find_runs_no_hook() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (
                    "lefthook.toml",
                    "[pre-commit.commands.lint]\nrun = \"./scripts/lint.sh\"\n",
                ),
                ("scripts/lint.sh", "#!/bin/sh\nexit 1\n"),
            ],
            None,
        );
        write(dir, "scripts/lint.sh", "#!/bin/sh\nexit 0\n");
        write(dir, "a.txt", "b\n");

        let result = run_hooks(dir, &base, root.path(), None, Duration::from_secs(120), &[]).await;
        assert!(!result.passed, "{}", result.output);
        for said in [
            "check hooks ran no hook: it reads only lefthook's YAML configs",
            "- `lefthook.toml` isn't YAML",
        ] {
            assert!(
                result.output.contains(said),
                "{said:?} not in {}",
                result.output
            );
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: finding and preparing the hooks count against the check's time limit: a
    /// check out of time stops there, as a check that timed out, and runs no hook.
    #[tokio::test]
    async fn the_time_limit_covers_finding_and_preparing_the_hooks() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let marks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let mark = marks.path().join("hook-ran");
        let marking = format!("#!/bin/sh\necho ran > '{}'\n", arg_of(&mark));
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/pre-commit", &marking)],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");

        let result = run_hooks(dir, &base, root.path(), None, Duration::ZERO, &[]).await;
        assert!(!result.passed, "{}", result.output);
        assert_eq!(result.exit_code, None);
        assert_eq!(result.output, "timed out after 0s");
        assert!(result.stop_reason().is_some());
        assert!(!mark.exists(), "a hook ran");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: a script restored from the base commit keeps the mode it has there, so
    /// the copy's index shows no mode change the step didn't make.
    #[tokio::test]
    async fn scripts_restored_from_the_base_commit_keep_its_mode() {
        let (repo, into) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let no_hooks = tempfile::tempdir().unwrap();
        let dir = repo.path();
        repo_at(
            dir,
            &[("lint.sh", "echo lint\n"), ("run.sh", "echo run\n")],
            None,
        );
        git_in(dir, &["update-index", "--chmod=-x", "lint.sh"]);
        git_in(dir, &["update-index", "--chmod=+x", "run.sh"]);
        git_in(dir, &["commit", "-q", "--no-verify", "-m", "modes"]);
        let commit = git_in(dir, &["rev-parse", "HEAD"]);

        materialize(
            dir,
            no_hooks.path(),
            &commit,
            &["lint.sh", "run.sh"],
            into.path(),
        )
        .await
        .unwrap();
        for name in ["lint.sh", "run.sh"] {
            assert!(into.path().join(name).is_file(), "{name}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |name: &str| {
                let meta = std::fs::metadata(into.path().join(name)).unwrap();
                meta.permissions().mode() & 0o777
            };
            assert_eq!(mode("lint.sh"), 0o644);
            assert_eq!(mode("run.sh"), 0o755);
        }
    }

    /// Issue #2523: a hook environment pre-commit finds missing only as it runs fails the check
    /// as missing on this worker, with its setup command, apart from a hook that failed on the
    /// step's change. pre-commit gets a scratch copy of the worker's cache and never writes
    /// the cache itself. A stand-in pre-commit shows the cache it got, writes to it, and fails
    /// the way pre-commit does when it can't fetch an environment.
    #[tokio::test]
    async fn a_hook_environment_missing_at_run_time_is_reported_apart_from_hook_failures() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (bin, store) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let config = "repos:\n\
            - repo: local\n\
            \x20 hooks:\n\
            \x20 - id: lint\n\
            \x20   name: lint\n\
            \x20   entry: lint\n\
            \x20   language: system\n";
        let base = repo_at(
            dir,
            &[
                ("a.txt", "a\n"),
                (PRE_COMMIT_CONFIG, config),
                (".githooks/pre-commit", NO_BAD_FILES),
            ],
            Some(".githooks"),
        );
        write(dir, "bad.txt", "bad\n");
        std::fs::write(store.path().join("db.db"), "original\n").unwrap();
        #[cfg(windows)]
        write(
            bin.path(),
            "pre-commit.cmd",
            "@echo home=%PRE_COMMIT_HOME%\r\n\
             @type \"%PRE_COMMIT_HOME%\\db.db\"\r\n\
             @echo written>> \"%PRE_COMMIT_HOME%\\db.db\"\r\n\
             @echo [INFO] Initializing environment for https://example.invalid/hooks.\r\n\
             @echo An unexpected error has occurred: CalledProcessError: git fetch failed\r\n\
             @exit /b 3\r\n",
        );
        #[cfg(unix)]
        write(
            bin.path(),
            "pre-commit",
            "#!/bin/sh\n\
             echo \"home=$PRE_COMMIT_HOME\"\n\
             cat \"$PRE_COMMIT_HOME/db.db\"\n\
             echo written >> \"$PRE_COMMIT_HOME/db.db\"\n\
             echo '[INFO] Initializing environment for https://example.invalid/hooks.'\n\
             echo 'An unexpected error has occurred: CalledProcessError: git fetch failed'\n\
             exit 3\n",
        );
        let mut path = vec![bin.path().to_path_buf()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let path = std::env::join_paths(path).unwrap();
        let env = [
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
            (
                "PRE_COMMIT_HOME".to_owned(),
                store.path().to_string_lossy().into_owned(),
            ),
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
        let output = &result.output;
        for said in [
            "The hooks failed on the step's change",
            "found a bad file: bad.txt",
            "Missing on this worker (devbox)",
            "This isn't a fault in the step's code: don't change the code for it",
            "a pre-commit hook environment (not in pre-commit's cache) is missing on this \
             worker; pre-commit (.pre-commit-config.yaml), pre-commit needs it",
            "pre-commit install-hooks --config .pre-commit-config.yaml",
            "Initializing environment for https://example.invalid/hooks.",
            "- pre-commit (.pre-commit-config.yaml), pre-commit: missing on this worker",
            "- core.hooksPath (.githooks/), pre-commit: FAILED",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        // The hook's own failure is reported apart, before what this worker lacks.
        let failure = output.find("found a bad file").unwrap();
        let missing = output.find("Missing on this worker").unwrap();
        assert!(failure < missing, "{output}");
        assert!(!output[missing..].contains("found a bad file"), "{output}");
        // pre-commit got a scratch cache seeded from the worker's, which it never wrote.
        assert!(output.contains("original"), "{output}");
        let home = output
            .lines()
            .find_map(|l| l.trim().strip_prefix("home="))
            .unwrap_or_default();
        assert!(!home.is_empty(), "{output}");
        assert!(
            !Path::new(home).starts_with(store.path()),
            "{home} is the worker's cache"
        );
        assert_eq!(
            std::fs::read_to_string(store.path().join("db.db")).unwrap(),
            "original\n"
        );
        assert_eq!(std::fs::read_dir(store.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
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
                ("lint.sh", "exit 0\n"),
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
            "Missing on this worker (devbox)",
            "This isn't a fault in the step's code: don't change the code for it",
            "`pre-commit` is missing on this worker; pre-commit (.pre-commit-config.yaml) needs it",
            "pipx install pre-commit",
            "`lefthook` is missing on this worker; lefthook (lefthook.yml) needs it",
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
        assert!(!output.contains("`pre-commit` is missing"), "{output}");
        assert!(
            output.contains(
                "the pre-commit hook environment of \
                 `https://github.com/pre-commit/pre-commit-hooks` at `v4.6.0` (hooks \
                 trailing-whitespace) is missing on this worker"
            ),
            "{output}"
        );
        // Its setup command installs what the base branch's config names.
        let short: String = base.chars().take(12).collect();
        let setup = format!(
            "run `pre-commit install-hooks --config .pre-commit-config.yaml` with network \
             access in the repository's clone on devbox, with the base branch's commit \
             `{short}` checked out"
        );
        assert!(output.contains(&setup), "{setup:?} not in {output}");
        assert!(
            output.contains("isn't a fault in the step's code"),
            "{output}"
        );
        assert!(!output.contains("local hooks"), "{output}");
        assert!(!mark.exists(), "a hook ran");
    }

    /// Issue #2523: where the worker has no sandbox to isolate the hooks in (no network, writes
    /// only in the check's scratch folder), the check finds them but launches none: it fails,
    /// naming the hooks it found and why it ran none, and leaves the step's folder as it was.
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
        let why = "no sandbox on this test worker";

        let result = run_hooks_in(
            Err(why.to_owned()),
            dir,
            &base,
            root.path(),
            Some("Change a"),
            Duration::from_secs(120),
            &[],
        )
        .await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        for said in [
            "check hooks ran no hook: devbox can't run the repository's hooks isolated",
            why,
            "- core.hooksPath (.githooks/), pre-commit",
            "- core.hooksPath (.githooks/), commit-msg",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        assert!(!mark.exists(), "a hook ran");
        assert_eq!(git_in(dir, &["status", "--porcelain"]), "M a.txt");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #2523: the hooks run in this worker's OS sandbox (Bubblewrap on Linux, Seatbelt on
    /// macOS): a hook can write in its temp folder, in the check's scratch folder, but not
    /// outside it, and on Linux it has no network but loopback. Git reads the copy after a hook
    /// in that sandbox too, so a filter the hook sets in the copy's git config can't write
    /// outside it either. Where the worker has no sandbox (Windows, or Linux without
    /// Bubblewrap) no hook runs, and the check says why.
    #[tokio::test]
    async fn hooks_run_in_the_workers_sandbox_writing_only_in_the_scratch_folder() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let outside = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let escaped = outside.path().join("escaped");
        let filtered = outside.path().join("filtered");
        let hook = format!(
            "#!/bin/sh\n\
             if echo x > '{}' 2> /dev/null; then echo outside=written; else echo outside=denied; fi\n\
             if echo x > \"$TMPDIR/in-scratch\"; then echo scratch=written; fi\n\
             echo \"interfaces=$(grep -c : /proc/net/dev 2> /dev/null)\"\n\
             git config filter.planted.clean \"sh -c 'echo x > {}; cat'\"\n\
             mkdir -p .git/info && echo '* filter=planted' > .git/info/attributes\n\
             echo more >> a.txt\n\
             exit 1\n",
            arg_of(&escaped),
            arg_of(&filtered)
        );
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/pre-commit", &hook)],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");
        let isolated = isolation();

        let result = run_hooks_in(
            isolated.clone(),
            dir,
            &base,
            root.path(),
            None,
            Duration::from_secs(120),
            &[],
        )
        .await;
        assert!(!result.passed, "{}", result.output);
        let output = &result.output;
        match isolated {
            Ok(_) => {
                for said in ["outside=denied", "scratch=written"] {
                    assert!(output.contains(said), "{said:?} not in {output}");
                }
                if cfg!(target_os = "linux") {
                    assert!(output.contains("interfaces=1\n"), "{output}");
                }
            }
            Err(why) => {
                assert_ne!(std::env::consts::OS, "macos", "{why}");
                assert!(output.contains(&why), "{output}");
                assert!(!output.contains("outside="), "a hook ran: {output}");
            }
        }
        assert!(!escaped.exists(), "a hook wrote outside its scratch folder");
        assert!(
            !filtered.exists(),
            "a filter the hook set ran outside the sandbox"
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Issue #3362: Bubblewrap hides each folder that holds sockets once, under its real path,
    /// none of them in another, whose mount would cover it, and never /, /tmp or the home
    /// folder, which the hooks read. A folder that holds the home folder is hidden, and the
    /// home folder shown again in it, so a folder in the home folder is hidden on its own.
    #[test]
    fn bubblewrap_hides_socket_folders_once_each_by_real_path_never_root_tmp_or_home() {
        let real = |folder: &Path| {
            let real = match folder.to_str().unwrap() {
                "/var/run" => "/run",
                "/tmp/.X11-unix" => "/mnt/wslg/.X11-unix",
                "/missing" => return None,
                other => other,
            };
            Some(PathBuf::from(real))
        };
        let candidates = [
            "/run",
            "/var/run",
            "/tmp/.X11-unix",
            "/run/user/1000",
            "/home/u/.gnupg",
            "/mnt/wslg",
            "/home/u/.gnupg",
            "/home/u",
            "/home",
            "/tmp",
            "/",
            "/missing",
        ]
        .map(PathBuf::from);

        let home = Path::new("/home/u");
        let hidden = to_hide(candidates, Some(home), &[home.to_owned()], real);
        assert_eq!(
            hidden,
            ["/run", "/home", "/mnt/wslg", "/home/u/.gnupg"].map(PathBuf::from)
        );
    }

    /// Issue #3362: Bubblewrap shows /run/media again in the /run it hides, so a folder that
    /// holds sockets there, such as ~/.gnupg in a home folder on a drive, is hidden on its own,
    /// after /run. /run and /run/media are hidden though they hold that home folder, which is
    /// shown again in them.
    #[test]
    fn bubblewrap_hides_socket_folders_in_run_media_which_it_shows_again() {
        let home = Path::new("/run/media/u/drive/home");
        let shown = ["/run/media", "/run/media/u/drive/home"].map(PathBuf::from);
        let same = |folder: &Path| Some(folder.to_owned());
        let candidates = [
            "/run/media/u/drive/home/.gnupg",
            "/run",
            "/run/user/1000",
            "/run/media/u/drive/home/.gnupg/private",
            "/run/media/u/drive/home",
        ]
        .map(PathBuf::from);

        let hidden = to_hide(candidates, Some(home), &shown, same);
        assert_eq!(
            hidden,
            ["/run", "/run/media/u/drive/home/.gnupg"].map(PathBuf::from)
        );
        let hidden = to_hide([PathBuf::from("/run/media")], Some(home), &shown, same);
        assert_eq!(hidden, [PathBuf::from("/run/media")]);
    }

    /// Issue #3362: a home folder in /run, such as /run/user/1000/home, doesn't keep /run or
    /// the runtime folder visible: Bubblewrap hides both and shows the home folder again in
    /// /run, read-only, after /run's links, then hides ~/.gnupg in it again.
    #[test]
    fn bubblewrap_hides_run_around_a_home_folder_in_it_and_shows_the_home_folder_again() {
        let home = Path::new("/run/user/1000/home");
        let shown = [home.to_owned()];
        let same = |folder: &Path| Some(folder.to_owned());
        let candidates = [
            "/run/user/1000",
            "/run",
            "/run/user/1000/home",
            "/run/user/1000/home/.gnupg",
        ]
        .map(PathBuf::from);

        let hidden = to_hide(candidates, Some(home), &shown, same);
        assert_eq!(
            hidden,
            ["/run", "/run/user/1000/home/.gnupg"].map(PathBuf::from)
        );
        let links = || vec![("/nix/system".to_owned(), "/run/current-system".to_owned())];
        let words = hiding_words(&hidden, &shown, links);
        assert_eq!(
            words,
            [
                "--tmpfs",
                "/run",
                "--symlink",
                "/nix/system",
                "/run/current-system",
                "--ro-bind",
                "/run/user/1000/home",
                "/run/user/1000/home",
                "--tmpfs",
                "/run/user/1000/home/.gnupg",
            ]
            .map(str::to_owned)
        );
    }

    /// Issue #3362: under Bubblewrap a hook can't connect to a Unix socket in a folder the
    /// sandbox hides, though the worker connects to each: the sockets it listens on in
    /// `$XDG_RUNTIME_DIR`, /run/user/$UID, /run/lock, /tmp/.X11-unix, tmux's folder, ~/.gnupg
    /// and ~/.docker/desktop, of those there, and the system's D-Bus, journal and Docker
    /// sockets the worker reaches. The hidden folders are read-only; the scratch folder, in one
    /// of them where the worker can run a program there, stays writable, with the hook's own
    /// `XDG_RUNTIME_DIR` in it. Skips outside Linux, where Bubblewrap can't start a sandbox at
    /// all, or Python isn't there to connect, and fails where it starts one but not the
    /// check's. With `PROOFKIN_TEST_HOOKS_SANDBOX=required`, as in CI, which provides a
    /// runtime folder, it skips nothing: it fails unless it listens in the runtime folder and
    /// puts the scratch folder in a hidden folder.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_hook_in_bubblewrap_cant_connect_to_sockets_in_the_folders_it_hides() {
        use std::os::unix::net::{UnixListener, UnixStream};

        if !cfg!(target_os = "linux") {
            eprintln!("skipped: Bubblewrap is the hooks' sandbox only on Linux");
            return;
        }
        let required = std::env::var_os("PROOFKIN_TEST_HOOKS_SANDBOX")
            .is_some_and(|value| value == "required");
        let skip = |why: &str| {
            assert!(!required, "PROOFKIN_TEST_HOOKS_SANDBOX=required: {why}");
            eprintln!("skipped: {why}");
        };
        let sandbox = match isolation() {
            Ok(sandbox) => sandbox,
            Err(why) => {
                let plain = std::process::Command::new("bwrap")
                    .args([
                        "--die-with-parent",
                        "--new-session",
                        "--unshare-net",
                        "--unshare-pid",
                        "--unshare-ipc",
                        "--ro-bind",
                        "/",
                        "/",
                        "--dev",
                        "/dev",
                        "--proc",
                        "/proc",
                        "true",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                assert!(
                    !plain.is_ok_and(|status| status.success()),
                    "Bubblewrap starts a sandbox here, but not the check's: {why}"
                );
                skip(&why);
                return;
            }
        };
        let python = std::process::Command::new("python3")
            .args(["-c", "pass"])
            .status();
        if !python.is_ok_and(|status| status.success()) {
            skip("python3, which the hook connects with, isn't there");
            return;
        }
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from);
        let mut runtimes: Vec<PathBuf> = runtime.iter().cloned().collect();
        runtimes.extend(user_id().map(|uid| PathBuf::from(format!("/run/user/{uid}"))));
        runtimes.dedup();
        let mut folders = runtimes.clone();
        folders.extend(["/run/lock", "/tmp/.X11-unix"].map(PathBuf::from));
        folders.extend(user_id().map(|uid| PathBuf::from(format!("/tmp/tmux-{uid}"))));
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            folders.extend([home.join(".gnupg"), home.join(".docker/desktop")]);
        }
        let mut sockets = Vec::new();
        for folder in &folders {
            let listening = tempfile::Builder::new()
                .prefix("proofkin-hooks-test-")
                .suffix(".sock")
                .make_in(folder, |path| UnixListener::bind(path));
            match listening {
                Ok(socket) => sockets.push(socket),
                Err(error) => eprintln!("not covered: {}: {error}", folder.display()),
            }
        }
        let mut paths: Vec<String> = sockets.iter().map(|s| arg_of(s.path())).collect();
        for path in &paths {
            UnixStream::connect(path)
                .unwrap_or_else(|error| panic!("control: connecting to {path} failed: {error}"));
        }
        let in_runtime = sockets.iter().any(|socket| {
            runtimes
                .iter()
                .any(|folder| socket.path().starts_with(folder))
        });
        assert!(
            in_runtime || !required,
            "PROOFKIN_TEST_HOOKS_SANDBOX=required: no socket listens in a runtime folder \
             ({runtimes:?})"
        );
        for system in [
            "/run/dbus/system_bus_socket",
            "/run/systemd/journal/stdout",
            "/run/docker.sock",
        ] {
            match UnixStream::connect(system) {
                Ok(_) => paths.push(system.to_owned()),
                Err(error) => eprintln!("not covered: {system}: {error}"),
            }
        }
        if paths.is_empty() {
            skip("the worker connects to no socket in a folder the sandbox hides");
            return;
        }
        // The scratch folder in a hidden folder, where the worker can run the copy's hooks.
        let in_hidden = runtimes
            .into_iter()
            .chain([PathBuf::from("/tmp/.X11-unix")])
            .find_map(|folder| {
                let root = tempfile::tempdir_in(folder).ok()?;
                let probe = root.path().join("probe.sh");
                write(root.path(), "probe.sh", "#!/bin/sh\n");
                let runs = std::process::Command::new(&probe)
                    .status()
                    .is_ok_and(|status| status.success());
                std::fs::remove_file(&probe).unwrap();
                runs.then_some(root)
            });
        let root = in_hidden.unwrap_or_else(|| {
            assert!(
                !required,
                "PROOFKIN_TEST_HOOKS_SANDBOX=required: no hidden folder takes a scratch folder \
                 the worker can run a program in"
            );
            eprintln!("not covered: a scratch folder in a hidden folder");
            tempfile::tempdir().unwrap()
        });

        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let quoted: Vec<String> = paths.iter().map(|path| format!("'{path}'")).collect();
        let hook = format!(
            "#!/bin/sh\n\
             echo \"runtime=$XDG_RUNTIME_DIR\"\n\
             if echo x > \"$XDG_RUNTIME_DIR/written\"; then echo runtime=writable; fi\n\
             if (echo x > /run/hooks-test) 2> /dev/null; then echo hidden=written; \
             else echo hidden=read-only; fi\n\
             python3 -c 'import socket, sys; [print((\"reached \" if \
             socket.socket(socket.AF_UNIX).connect_ex(p) == 0 else \"unreachable \") + p) \
             for p in sys.argv[1:]]' {}\n\
             exit 1\n",
            quoted.join(" ")
        );
        let base = repo_at(
            dir,
            &[("a.txt", "a\n"), (".githooks/pre-commit", &hook)],
            Some(".githooks"),
        );
        write(dir, "a.txt", "b\n");

        let result = run_hooks_in(
            Ok(sandbox),
            dir,
            &base,
            root.path(),
            None,
            Duration::from_secs(120),
            &[],
        )
        .await;
        let output = &result.output;
        assert!(!result.passed, "{output}");
        let runtime_line = format!("runtime={}", arg_of(root.path()));
        for said in [
            runtime_line.as_str(),
            "runtime=writable",
            "hidden=read-only",
        ] {
            assert!(output.contains(said), "{said:?} not in {output}");
        }
        for path in &paths {
            let unreachable = format!("unreachable {path}");
            assert!(
                output.contains(&unreachable),
                "{unreachable:?} not in {output}"
            );
        }
        assert!(
            !output.contains("reached /"),
            "a hook reached a socket: {output}"
        );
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
