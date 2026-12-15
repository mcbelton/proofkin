//! The git hook setups a repository has (#2523), and the hook tools they need that this worker
//! lacks. Proofkin's worktrees run git with hooks off (see `crate::worktree`), so a
//! repository's own hooks, which may lint, format or look for secrets, never run on a step's
//! commits. This finds them, for Connect a repository, `proofkin doctor --profile` and the
//! `hooks` check (see `crate::hooks_check`), so the three agree:
//!
//! - pre-commit: `.pre-commit-config.yaml`; it needs `pre-commit` and the hook environments its
//!   config names, which pre-commit installs in its cache;
//! - husky: hook files in `.husky/`; it needs Node;
//! - lefthook: `lefthook.yml`, `.lefthook.yml` and their other names (see
//!   [`LEFTHOOK_CONFIGS`]); it needs `lefthook`;
//! - a `core.hooksPath` that names a folder with hook files in the repository's tree, such as
//!   `.githooks/`; its hooks need no tool.
//!
//! Hook scripts in a clone's `.git/hooks` are no setup: they aren't in the repository's tree,
//! so they can't come from its base branch. Nor is the hooks folder Proofkin's own git
//! commands name ([`PROOFKIN_HOOKS`], or any folder outside the repository).
//!
//! Detection reads files through [`Files`]: a working tree ([`WorkingTree`]) or a commit's tree
//! ([`GitTree`]). It only reads: it runs none of the repository's files, and none of the hook
//! tools, and uses no network.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::check_tools::find_program;

/// The hooks git runs on a client, as the files of a hooks folder are named.
const HOOK_NAMES: [&str; 15] = [
    "applypatch-msg",
    "commit-msg",
    "post-applypatch",
    "post-checkout",
    "post-commit",
    "post-merge",
    "post-rewrite",
    "pre-applypatch",
    "pre-auto-gc",
    "pre-commit",
    "pre-merge-commit",
    "pre-push",
    "pre-rebase",
    "prepare-commit-msg",
    "push-to-checkout",
];

/// pre-commit's config file.
pub const PRE_COMMIT_CONFIG: &str = ".pre-commit-config.yaml";
/// husky's hooks folder.
pub const HUSKY_DIR: &str = ".husky";
/// lefthook's config files, in the order lefthook looks for them.
pub const LEFTHOOK_CONFIGS: [&str; 20] = [
    "lefthook.yml",
    ".lefthook.yml",
    ".config/lefthook.yml",
    "lefthook.yaml",
    ".lefthook.yaml",
    ".config/lefthook.yaml",
    "lefthook.toml",
    ".lefthook.toml",
    ".config/lefthook.toml",
    "lefthook.json",
    ".lefthook.json",
    ".config/lefthook.json",
    "lefthook.jsonc",
    ".lefthook.jsonc",
    ".config/lefthook.jsonc",
    // Older lefthook releases' names with a dot folder.
    ".config/.lefthook.yml",
    ".config/.lefthook.yaml",
    ".config/.lefthook.toml",
    ".config/.lefthook.json",
    ".config/.lefthook.jsonc",
];
/// The hooks folder Proofkin's own git commands name, relative to the repository (see
/// `crate::worktree`): never a hook setup.
pub const PROOFKIN_HOOKS: &str = ".no-hooks";

/// The most of a file read, in bytes: hook configs are small.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// A way to read a repository's files.
pub trait Files {
    /// The text of the file at `path` (relative to the repository's root, with `/`), or `None`
    /// when there is none (or it can't be read).
    fn read(&self, path: &str) -> Option<String>;
}

/// `path`, if it may name a file in a repository's tree: relative, with `/`, no `.` or `..`
/// part, nothing in `.git`, and no control characters.
fn tree_path(path: &str) -> Option<&str> {
    let parts: Vec<&str> = path.split('/').collect();
    let ok = !path.is_empty()
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && parts
            .iter()
            .all(|p| !p.is_empty() && *p != "." && *p != "..")
        && !parts[0].eq_ignore_ascii_case(".git")
        && !Path::new(path).is_absolute();
    ok.then_some(path)
}

/// The files of a working tree at its folder.
pub struct WorkingTree<'a>(pub &'a Path);

impl Files for WorkingTree<'_> {
    fn read(&self, path: &str) -> Option<String> {
        let file = self.0.join(tree_path(path)?);
        let meta = file.symlink_metadata().ok()?;
        // A link is read as git keeps it: its target, never what it points to.
        if meta.file_type().is_symlink() {
            return Some(
                std::fs::read_link(&file)
                    .ok()?
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            return None;
        }
        let bytes = std::fs::read(&file).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// The files of a commit's tree, such as a base branch's, as `git cat-file --batch` reads
/// them: whatever is in the working tree, or in `.git/hooks`, doesn't count.
pub struct GitTree {
    tree: String,
    batch: Mutex<Option<Batch>>,
}

struct Batch {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `git -C repo <args>`, without prompts, and without an fsmonitor the clone's config may name.
fn git(repo: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    cmd
}

impl GitTree {
    /// The tree of `rev` (a branch, a commit, `HEAD`) in the repository at `repo`.
    pub fn open(repo: &Path, rev: &str) -> Result<Self> {
        if rev.starts_with('-') || rev.contains(char::is_whitespace) {
            bail!("'{rev}' isn't a revision");
        }
        let spec = format!("{rev}^{{tree}}");
        let out = git(repo, &["rev-parse", "--verify", "--quiet", &spec])
            .output()
            .context("running git (is it installed and on PATH?)")?;
        let tree = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || tree.is_empty() {
            bail!("{} has no commit {rev}", repo.display());
        }
        let mut child = git(repo, &["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("running git cat-file")?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            bail!("git cat-file has no pipes");
        };
        let batch = Batch {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        Ok(Self {
            tree,
            batch: Mutex::new(Some(batch)),
        })
    }
}

impl Batch {
    /// The blob at `object`; `Ok(None)` when there is none.
    fn blob(&mut self, object: &str) -> std::io::Result<Option<String>> {
        writeln!(self.stdin, "{object}")?;
        self.stdin.flush()?;
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        let parts: Vec<&str> = header.trim_end().split(' ').collect();
        let [_, kind, size] = parts[..] else {
            return Ok(None);
        };
        let Ok(size) = size.parse::<u64>() else {
            return Ok(None);
        };
        // Its content, then a line feed.
        let mut body = Vec::new();
        (&mut self.stdout).take(size + 1).read_to_end(&mut body)?;
        if body.len() as u64 != size + 1 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        body.pop();
        let blob = kind == "blob" && size <= MAX_FILE_BYTES;
        Ok(blob.then(|| String::from_utf8_lossy(&body).into_owned()))
    }
}

impl Files for GitTree {
    fn read(&self, path: &str) -> Option<String> {
        let path = tree_path(path)?;
        let mut batch = self.batch.lock().ok()?;
        match batch.as_mut()?.blob(&format!("{}:{path}", self.tree)) {
            Ok(text) => text,
            Err(_) => {
                // Out of step with git: no more reads.
                *batch = None;
                None
            }
        }
    }
}

/// The `core.hooksPath` git config sets for the clone at `root`, as a path in its tree; `None`
/// when none is set, or it names a folder outside the repository (a user's own hooks, say).
/// It reads git's config only.
pub fn configured_hooks_path(root: &Path) -> Option<String> {
    let out = git(root, &["config", "--get", "core.hooksPath"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    hooks_path_in(root, String::from_utf8_lossy(&out.stdout).trim())
}

/// `value`, a `core.hooksPath`, as a folder in the tree of the repository at `root`: git takes
/// a relative one from the working tree's top.
fn hooks_path_in(root: &Path, value: &str) -> Option<String> {
    if value.is_empty() || value.starts_with('~') {
        return None;
    }
    let path = Path::new(value);
    let relative = if path.is_absolute() {
        let canon = |p: &Path| std::fs::canonicalize(p).ok();
        let (root, path) = (canon(root)?, canon(path)?);
        path.strip_prefix(&root).ok()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    let mut parts = Vec::new();
    for part in relative.components() {
        match part {
            Component::Normal(p) => parts.push(p.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let folder = parts.join("/");
    tree_path(&folder).map(str::to_owned)
}

/// A git hook setup a repository has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// pre-commit, with its config file.
    PreCommit { config: String },
    /// husky, with the hooks in its folder.
    Husky { hooks: Vec<String> },
    /// lefthook, with its config file.
    Lefthook { config: String },
    /// A `core.hooksPath` folder in the tree, with its hooks.
    HooksPath { folder: String, hooks: Vec<String> },
}

impl Setup {
    /// The tool its hooks need: none for a hooks folder's scripts.
    pub fn tool(&self) -> Option<Tool> {
        match self {
            Self::PreCommit { .. } => Some(Tool::PreCommit),
            Self::Husky { .. } => Some(Tool::Node),
            Self::Lefthook { .. } => Some(Tool::Lefthook),
            Self::HooksPath { .. } => None,
        }
    }

    /// It in words: "pre-commit (.pre-commit-config.yaml)".
    pub fn describe(&self) -> String {
        match self {
            Self::PreCommit { config } => format!("pre-commit ({config})"),
            Self::Husky { hooks } => format!("husky ({HUSKY_DIR}/: {})", hooks.join(", ")),
            Self::Lefthook { config } => format!("lefthook ({config})"),
            Self::HooksPath { folder, hooks } => {
                format!("core.hooksPath {folder}/ ({})", hooks.join(", "))
            }
        }
    }
}

/// The hooks in the folder `folder` of `files`.
fn hooks_in(files: &dyn Files, folder: &str) -> Vec<String> {
    HOOK_NAMES
        .iter()
        .filter(|name| files.read(&format!("{folder}/{name}")).is_some())
        .map(|name| name.to_string())
        .collect()
}

/// The hook setups of the repository whose files are `files`, with the `core.hooksPath` its
/// clone sets (as [`configured_hooks_path`] reads it): none, one, or more than one.
pub fn detect(files: &dyn Files, hooks_path: Option<&str>) -> Vec<Setup> {
    let mut found = Vec::new();
    if files.read(PRE_COMMIT_CONFIG).is_some() {
        found.push(Setup::PreCommit {
            config: PRE_COMMIT_CONFIG.into(),
        });
    }
    let hooks = hooks_in(files, HUSKY_DIR);
    if !hooks.is_empty() {
        found.push(Setup::Husky { hooks });
    }
    if let Some(config) = LEFTHOOK_CONFIGS.iter().find(|c| files.read(c).is_some()) {
        found.push(Setup::Lefthook {
            config: config.to_string(),
        });
    }
    let folder = hooks_path
        .map(|p| p.trim_end_matches('/'))
        .and_then(tree_path)
        // Husky sets core.hooksPath to its own folder: that is husky, found above.
        .filter(|f| *f != HUSKY_DIR && !f.starts_with(".husky/"))
        .filter(|f| f.rsplit('/').next() != Some(PROOFKIN_HOOKS));
    if let Some(folder) = folder {
        let hooks = hooks_in(files, folder);
        if !hooks.is_empty() {
            found.push(Setup::HooksPath {
                folder: folder.into(),
                hooks,
            });
        }
    }
    found
}

/// A hook tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    PreCommit,
    Lefthook,
    Node,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Self::PreCommit => "pre-commit",
            Self::Lefthook => "lefthook",
            Self::Node => "Node",
        }
    }

    /// The program it is on PATH.
    pub fn program(self) -> &'static str {
        match self {
            Self::PreCommit => "pre-commit",
            Self::Lefthook => "lefthook",
            Self::Node => "node",
        }
    }

    /// How to install it.
    pub fn hint(self) -> &'static str {
        match self {
            Self::PreCommit => {
                "install it with: pipx install pre-commit (or pip install pre-commit)"
            }
            Self::Lefthook => {
                "install it with: npm install -g lefthook (or brew install lefthook, or scoop \
                 install lefthook)"
            }
            Self::Node => "install Node.js 18+ from nodejs.org, then run npm ci in the folder",
        }
    }
}

/// What of this worker the hook tools are looked for in.
#[derive(Debug, Clone, Default)]
pub struct Worker {
    /// Its PATH.
    pub path: OsString,
    /// pre-commit's cache, where it installs hook environments.
    pub pre_commit_home: Option<PathBuf>,
}

impl Worker {
    /// This process's.
    pub fn here() -> Self {
        Self {
            path: std::env::var_os("PATH").unwrap_or_default(),
            pre_commit_home: pre_commit_home(|name| std::env::var(name).ok()),
        }
    }
}

/// pre-commit's cache, with `var` reading the environment, as pre-commit finds it:
/// PRE_COMMIT_HOME, else `pre-commit` in XDG_CACHE_HOME, else in `~/.cache` (Python's `~` is
/// USERPROFILE on Windows, HOME elsewhere).
pub fn pre_commit_home(var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|v| !v.trim().is_empty());
    if let Some(home) = set("PRE_COMMIT_HOME") {
        return Some(PathBuf::from(home));
    }
    if let Some(cache) = set("XDG_CACHE_HOME") {
        return Some(Path::new(&cache).join("pre-commit"));
    }
    let home = if cfg!(windows) {
        set("USERPROFILE").or_else(|| set("HOME"))
    } else {
        set("HOME")
    }?;
    Some(Path::new(&home).join(".cache").join("pre-commit"))
}

/// The files in the repository's tree that the local `language: script` hooks of the
/// pre-commit config `config` run: their `entry`'s program, which pre-commit takes from the
/// repository's root.
pub fn local_scripts(config: &str) -> Vec<String> {
    let config = yaml(config);
    let mut scripts = Vec::new();
    for repo in config.get("repos").map(Yaml::items).unwrap_or_default() {
        if repo.get("repo").and_then(Yaml::text) != Some("local") {
            continue;
        }
        for hook in repo.get("hooks").map(Yaml::items).unwrap_or_default() {
            if hook.get("language").and_then(Yaml::text) != Some("script") {
                continue;
            }
            let entry = hook.get("entry").and_then(Yaml::text).unwrap_or_default();
            let mut program = entry.split_whitespace().next().unwrap_or_default();
            while let Some(rest) = program.strip_prefix("./") {
                program = rest;
            }
            if let Some(path) = tree_path(program)
                && !scripts.iter().any(|s| s == path)
            {
                scripts.push(path.to_owned());
            }
        }
    }
    scripts
}

/// A hook environment a pre-commit config needs: a hook repository at a revision (with the
/// extra dependencies its hooks add, after a `:`), and the hooks that use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub repo: String,
    pub rev: String,
    pub hooks: Vec<String>,
    /// pre-commit's cache has it, set up for its hooks' languages.
    pub installed: bool,
}

/// A hook setup, and what this worker has of what it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    pub setup: Setup,
    /// The tool it needs, if any, and where this worker has it (`None`: it lacks it).
    pub tool: Option<(Tool, Option<PathBuf>)>,
    /// For pre-commit, the hook environments its config needs.
    pub environments: Vec<Environment>,
}

/// What this worker has of what `setups`, of the repository whose files are `files`, need.
pub fn check(setups: Vec<Setup>, files: &dyn Files, worker: &Worker) -> Vec<Readiness> {
    setups
        .into_iter()
        .map(|setup| {
            let tool = setup
                .tool()
                .map(|tool| (tool, find_program(&worker.path, tool.program())));
            let environments = match &setup {
                Setup::PreCommit { config } => files
                    .read(config)
                    .map(|text| environments(&text, worker.pre_commit_home.as_deref()))
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            Readiness {
                setup,
                tool,
                environments,
            }
        })
        .collect()
}

/// What Connect and doctor say of a repository's hook setups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Ok(String),
    /// A tool or environment this worker lacks, with how to install it.
    Missing(String),
    Note(String),
}

impl Line {
    pub fn text(&self) -> &str {
        match self {
            Self::Ok(text) | Self::Missing(text) | Self::Note(text) => text,
        }
    }
}

/// `found` in words: each setup, the tool it needs and whether this worker has it, and each
/// tool or environment it lacks with how to install it; then that hooks can be left out of
/// `verify:` instead.
pub fn lines(found: &[Readiness]) -> Vec<Line> {
    if found.is_empty() {
        return vec![Line::Ok(
            "Git hooks: none (no pre-commit, husky or lefthook config, and no core.hooksPath \
             folder in its tree)"
                .into(),
        )];
    }
    let mut lines = Vec::new();
    for ready in found {
        let setup = ready.setup.describe();
        lines.push(match &ready.tool {
            None => Line::Ok(format!("Git hooks: {setup}; its hooks need no hook tool")),
            Some((tool, Some(_))) => Line::Ok(format!(
                "Git hooks: {setup}; it needs {}, which this machine has",
                tool.name()
            )),
            Some((tool, None)) => Line::Missing(format!(
                "Git hooks: {setup}; it needs {}, which this machine lacks: {}",
                tool.name(),
                tool.hint()
            )),
        });
        let lacking: Vec<&Environment> =
            ready.environments.iter().filter(|e| !e.installed).collect();
        if lacking.is_empty() && !ready.environments.is_empty() {
            lines.push(Line::Ok(format!(
                "Git hooks: the {} pre-commit hook environment(s) its config needs are installed",
                ready.environments.len()
            )));
        }
        for env in lacking {
            lines.push(Line::Missing(format!(
                "Git hooks: pre-commit's hook environment for {} at {} (hooks {}) isn't \
                 installed: run pre-commit install-hooks in the folder",
                env.repo,
                env.rev,
                env.hooks.join(", ")
            )));
        }
    }
    if lines.iter().any(|l| matches!(l, Line::Missing(_))) {
        lines.push(Line::Note(
            "Git hooks: or leave hooks out of verify: in the folder's plan conventions, so its \
             steps don't run them"
                .into(),
        ));
    }
    lines
}

/// What Connect and doctor say of the hook setups of the clone at `folder`: those committed at
/// its HEAD, with the `core.hooksPath` its config sets, and what `worker` lacks of them.
pub fn folder_lines(folder: &Path, worker: &Worker) -> Vec<Line> {
    let tree = match GitTree::open(folder, "HEAD") {
        Ok(tree) => tree,
        Err(e) => return vec![Line::Note(format!("Git hooks: not read: {e:#}"))],
    };
    let setups = detect(&tree, configured_hooks_path(folder).as_deref());
    lines(&check(setups, &tree, worker))
}

/// pre-commit's subfolder of a hook repository it sets up for `language`, before its `-`
/// and version; `None` for languages it sets nothing up for (system, script, docker, ...).
fn env_dir(language: &str) -> Option<&'static str> {
    Some(match language {
        "python" | "python_venv" => "py_env",
        "node" => "node_env",
        "ruby" => "rbenv",
        "golang" => "golangenv",
        "rust" => "rustenv",
        "conda" => "conda",
        "coursier" => "coursier_env",
        "dart" => "dartenv",
        "dotnet" => "dotnetenv",
        "haskell" => "hs_env",
        "julia" => "juliaenv",
        "lua" => "lua_env",
        "perl" => "perl_env",
        "r" => "renv",
        "swift" => "swift_env",
        _ => return None,
    })
}

/// A pre-commit hook's id, and its language where the config gives it.
type Hook = (String, Option<String>);

/// The hook environments the pre-commit config `config` needs, and whether pre-commit's cache
/// at `store` has each: pre-commit keeps each hook repository it cloned, by its URL (with its
/// hooks' extra dependencies) and revision, in `db.db`, and sets up each language's
/// environment in it. A local hook gets a repository of its own when its language needs one.
fn environments(config: &str, store: Option<&Path>) -> Vec<Environment> {
    let config = yaml(config);
    // (repository, revision) -> its hooks, each with its language where the config gives it.
    let mut needed: BTreeMap<(String, String), Vec<Hook>> = BTreeMap::new();
    for repo in config.get("repos").map(Yaml::items).unwrap_or_default() {
        let Some(url) = repo.get("repo").and_then(Yaml::text) else {
            continue;
        };
        let local = url == "local";
        if url == "meta" {
            continue;
        }
        let rev = if local {
            "1"
        } else {
            match repo.get("rev").and_then(Yaml::text) {
                Some(rev) => rev,
                None => continue,
            }
        };
        for hook in repo.get("hooks").map(Yaml::items).unwrap_or_default() {
            let Some(id) = hook.get("id").and_then(Yaml::text) else {
                continue;
            };
            let language = hook.get("language").and_then(Yaml::text).map(str::to_owned);
            if local && language.as_deref().and_then(env_dir).is_none() {
                continue;
            }
            let deps: Vec<&str> = hook
                .get("additional_dependencies")
                .map(Yaml::items)
                .unwrap_or_default()
                .iter()
                .filter_map(Yaml::text)
                .collect();
            let name = if deps.is_empty() {
                url.to_owned()
            } else {
                format!("{url}:{}", deps.join(","))
            };
            needed
                .entry((name, rev.to_owned()))
                .or_default()
                .push((id.to_owned(), language));
        }
    }
    let db = store.and_then(|store| {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        rusqlite::Connection::open_with_flags(store.join("db.db"), flags).ok()
    });
    needed
        .into_iter()
        .map(|((repo, rev), hooks)| {
            let installed = db
                .as_ref()
                .and_then(|db| {
                    db.query_row(
                        "SELECT path FROM repos WHERE repo = ?1 AND ref = ?2",
                        [&repo, &rev],
                        |row| row.get::<_, String>(0),
                    )
                    .ok()
                })
                .is_some_and(|path| set_up(Path::new(&path), &hooks));
            Environment {
                repo,
                rev,
                hooks: hooks.into_iter().map(|(id, _)| id).collect(),
                installed,
            }
        })
        .collect()
}

/// Whether pre-commit's clone at `path` is set up for `hooks`, each with the language the
/// config gives it (or else the clone's `.pre-commit-hooks.yaml` does): each language that
/// needs an environment has one pre-commit finished installing.
fn set_up(path: &Path, hooks: &[Hook]) -> bool {
    if !path.is_dir() {
        return false;
    }
    let manifest = WorkingTree(path)
        .read(".pre-commit-hooks.yaml")
        .map(|text| yaml(&text))
        .unwrap_or(Yaml::List(Vec::new()));
    let of_manifest = |id: &str| {
        manifest
            .items()
            .iter()
            .find(|h| h.get("id").and_then(Yaml::text) == Some(id))
            .and_then(|h| h.get("language").and_then(Yaml::text))
            .map(str::to_owned)
    };
    let entries: Vec<PathBuf> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    hooks.iter().all(|(id, language)| {
        let language = language.clone().or_else(|| of_manifest(id));
        let Some(dir) = language.as_deref().and_then(env_dir) else {
            return true;
        };
        entries.iter().any(|entry| {
            let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.starts_with(&format!("{dir}-"))
                && [".install_state_v1", ".install_state_v2"]
                    .iter()
                    .any(|state| entry.join(state).is_file())
        })
    })
}

/// The little of YAML hook configs use: block maps and lists, scalars, and flow lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Yaml {
    Text(String),
    List(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

impl Yaml {
    fn get(&self, key: &str) -> Option<&Yaml> {
        match self {
            Self::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    fn items(&self) -> &[Yaml] {
        match self {
            Self::List(items) => items,
            _ => &[],
        }
    }
}

struct YamlLine {
    indent: usize,
    text: String,
}

/// `text` read as YAML, leniently: what it can't read is left out.
fn yaml(text: &str) -> Yaml {
    let mut lines: Vec<YamlLine> = text
        .lines()
        .filter_map(|raw| {
            let body = without_comment(raw).trim_end();
            let content = body.trim_start();
            if content.is_empty() || content == "---" || content == "..." {
                return None;
            }
            Some(YamlLine {
                indent: body.len() - content.len(),
                text: content.to_owned(),
            })
        })
        .collect();
    let Some(indent) = lines.first().map(|l| l.indent) else {
        return Yaml::Map(Vec::new());
    };
    block(&mut lines, &mut 0, indent)
}

/// `line` without its comment: from a `#` at its start or after a space, outside quotes.
fn without_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut before = ' ';
    for (at, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == '"' || c == '\'') && " \t:[{,-".contains(before) => quote = Some(c),
            None if c == '#' && (before == ' ' || before == '\t' || at == 0) => {
                return &line[..at];
            }
            None => {}
        }
        before = c;
    }
    line
}

fn is_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ")
}

fn block(lines: &mut [YamlLine], at: &mut usize, indent: usize) -> Yaml {
    if is_item(&lines[*at].text) {
        list(lines, at, indent)
    } else {
        map(lines, at, indent)
    }
}

/// What is under a line at `indent`: a deeper block, else an empty text.
fn nested(lines: &mut [YamlLine], at: &mut usize, indent: usize) -> Yaml {
    match lines.get(*at).map(|l| l.indent) {
        Some(deeper) if deeper > indent => block(lines, at, deeper),
        _ => Yaml::Text(String::new()),
    }
}

fn list(lines: &mut [YamlLine], at: &mut usize, indent: usize) -> Yaml {
    let mut items = Vec::new();
    while *at < lines.len() && lines[*at].indent == indent && is_item(&lines[*at].text) {
        let rest = lines[*at].text[1..].trim_start().to_owned();
        if rest.is_empty() {
            *at += 1;
            items.push(nested(lines, at, indent));
        } else if key_value(&rest).is_some() || is_item(&rest) {
            // `- key: value` starts a map whose keys line up with `key`.
            let inner = indent + lines[*at].text.len() - rest.len();
            lines[*at] = YamlLine {
                indent: inner,
                text: rest,
            };
            items.push(block(lines, at, inner));
        } else {
            *at += 1;
            items.push(scalar(&rest));
        }
    }
    Yaml::List(items)
}

fn map(lines: &mut [YamlLine], at: &mut usize, indent: usize) -> Yaml {
    let mut entries = Vec::new();
    while *at < lines.len() && lines[*at].indent == indent && !is_item(&lines[*at].text) {
        let Some((key, value)) = key_value(&lines[*at].text) else {
            *at += 1;
            continue;
        };
        *at += 1;
        let value = if value.is_empty() {
            match lines.get(*at) {
                Some(l) if l.indent == indent && is_item(&l.text) => list(lines, at, indent),
                _ => nested(lines, at, indent),
            }
        } else if value.starts_with('|') || value.starts_with('>') {
            let mut text = Vec::new();
            while let Some(line) = lines.get(*at).filter(|l| l.indent > indent) {
                text.push(line.text.clone());
                *at += 1;
            }
            Yaml::Text(text.join("\n"))
        } else {
            scalar(&value)
        };
        entries.push((key, value));
    }
    Yaml::Map(entries)
}

/// `text`'s key and value, if it is `key: value` or `key:`.
fn key_value(text: &str) -> Option<(String, String)> {
    if text.starts_with(['[', '{']) {
        return None;
    }
    let mut quote: Option<char> = None;
    for (at, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == '"' || c == '\'') && at == 0 => quote = Some(c),
            None if c == ':' => {
                let rest = &text[at + 1..];
                if rest.is_empty() || rest.starts_with([' ', '\t']) {
                    return Some((unquote(text[..at].trim()), rest.trim().to_owned()));
                }
            }
            None => {}
        }
    }
    None
}

/// A scalar, or a flow list's scalars.
fn scalar(text: &str) -> Yaml {
    let text = text.trim();
    let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) else {
        return Yaml::Text(unquote(text));
    };
    let mut items = Vec::new();
    let (mut quote, mut start) = (None, 0);
    for (at, c) in inner.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => {
                items.push(&inner[start..at]);
                start = at + 1;
            }
            None => {}
        }
    }
    items.push(&inner[start..]);
    Yaml::List(
        items
            .into_iter()
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| Yaml::Text(unquote(item)))
            .collect(),
    )
}

fn unquote(text: &str) -> String {
    let quoted = |q: char| text.strip_prefix(q).and_then(|t| t.strip_suffix(q));
    if let Some(inner) = quoted('"') {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = quoted('\'') {
        return inner.replace("''", "'");
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs git in `dir`, as a person who signs nothing.
    fn git_in(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A folder with these files.
    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    /// A git repository with these files committed.
    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tree(files);
        git_in(dir.path(), &["init", "-q"]);
        git_in(dir.path(), &["add", "-A"]);
        git_in(dir.path(), &["commit", "-q", "--no-verify", "-m", "start"]);
        dir
    }

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(Line::text).collect()
    }

    /// The tool `found` needs, and whether this worker has it.
    fn tool_of(found: &Readiness) -> Option<(Tool, bool)> {
        found.tool.as_ref().map(|(tool, at)| (*tool, at.is_some()))
    }

    #[test]
    fn each_hook_setup_is_detected() {
        let pre_commit = tree(&[(PRE_COMMIT_CONFIG, "repos: []\n")]);
        assert_eq!(
            detect(&WorkingTree(pre_commit.path()), None),
            [Setup::PreCommit {
                config: PRE_COMMIT_CONFIG.into()
            }]
        );
        let husky = tree(&[
            (".husky/pre-commit", "npx lint-staged\n"),
            (".husky/commit-msg", "npx commitlint --edit \"$1\"\n"),
            (".husky/_/husky.sh", ""),
        ]);
        // Husky points core.hooksPath at its own folder: that is husky, not a hooks folder.
        assert_eq!(
            detect(&WorkingTree(husky.path()), Some(".husky/_")),
            [Setup::Husky {
                hooks: vec!["commit-msg".into(), "pre-commit".into()]
            }]
        );
        for config in LEFTHOOK_CONFIGS {
            let lefthook = tree(&[(config, "pre-commit:\n  commands: {}\n")]);
            assert_eq!(
                detect(&WorkingTree(lefthook.path()), None),
                [Setup::Lefthook {
                    config: config.into()
                }],
                "{config}"
            );
        }

        // A core.hooksPath folder, as the clone's config names it, committed at HEAD.
        let hooks_path = repo(&[(".githooks/pre-commit", "#!/bin/sh\nexit 0\n")]);
        git_in(
            hooks_path.path(),
            &["config", "core.hooksPath", ".githooks/"],
        );
        let set = configured_hooks_path(hooks_path.path());
        assert_eq!(set.as_deref(), Some(".githooks"));
        let head = GitTree::open(hooks_path.path(), "HEAD").unwrap();
        let found = Setup::HooksPath {
            folder: ".githooks".into(),
            hooks: vec!["pre-commit".into()],
        };
        assert_eq!(detect(&head, set.as_deref()), [found]);
        // A folder only in the working tree isn't in the commit's tree.
        std::fs::create_dir_all(hooks_path.path().join(".other")).unwrap();
        std::fs::write(hooks_path.path().join(".other/commit-msg"), "exit 1\n").unwrap();
        assert_eq!(detect(&head, Some(".other")), []);
        assert_eq!(
            texts(&folder_lines(hooks_path.path(), &Worker::default())),
            ["Git hooks: core.hooksPath .githooks/ (pre-commit); its hooks need no hook tool"]
        );
    }

    #[test]
    fn a_repository_with_no_hook_setup_has_none() {
        let none = repo(&[("README.md", "# App\n"), ("package.json", "{}\n")]);
        assert_eq!(detect(&WorkingTree(none.path()), None), []);
        assert_eq!(
            texts(&folder_lines(none.path(), &Worker::default())),
            [
                "Git hooks: none (no pre-commit, husky or lefthook config, and no core.hooksPath \
                 folder in its tree)"
            ]
        );
    }

    #[test]
    fn a_repository_can_have_two_hook_setups() {
        let both = tree(&[
            (PRE_COMMIT_CONFIG, "repos: []\n"),
            ("lefthook.yml", "pre-push:\n  commands: {}\n"),
        ]);
        assert_eq!(
            detect(&WorkingTree(both.path()), None),
            [
                Setup::PreCommit {
                    config: PRE_COMMIT_CONFIG.into()
                },
                Setup::Lefthook {
                    config: "lefthook.yml".into()
                },
            ]
        );
    }

    #[test]
    fn hook_scripts_only_in_git_hooks_are_no_setup() {
        let clone = repo(&[("README.md", "# App\n")]);
        let hooks = clone.path().join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::write(hooks.join("commit-msg"), "#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(detect(&WorkingTree(clone.path()), None), []);
        // Even when core.hooksPath names it.
        assert_eq!(detect(&WorkingTree(clone.path()), Some(".git/hooks")), []);
        git_in(clone.path(), &["config", "core.hooksPath", ".git/hooks"]);
        assert!(
            folder_lines(clone.path(), &Worker::default())[0]
                .text()
                .starts_with("Git hooks: none"),
        );
    }

    #[test]
    fn proofkins_own_hooks_path_is_not_a_setup() {
        let clone = repo(&[
            (".no-hooks/pre-commit", "#!/bin/sh\nexit 1\n"),
            ("README.md", "# App\n"),
        ]);
        // The relative one some of its git commands name.
        let head = GitTree::open(clone.path(), "HEAD").unwrap();
        assert_eq!(detect(&head, Some(PROOFKIN_HOOKS)), []);
        // And a worktrees folder's, outside the repository.
        let worktrees = tree(&[(".no-hooks/pre-commit", "exit 1\n")]);
        let outside = worktrees.path().join(PROOFKIN_HOOKS);
        let outside = outside.display().to_string();
        git_in(clone.path(), &["config", "core.hooksPath", &outside]);
        assert_eq!(configured_hooks_path(clone.path()), None);
        assert!(
            folder_lines(clone.path(), &Worker::default())[0]
                .text()
                .starts_with("Git hooks: none"),
        );
    }

    #[test]
    fn a_missing_hook_tool_or_environment_is_reported_with_its_hint() {
        const BLACK: &str = "https://github.com/psf/black";
        const ESLINT: &str = "https://github.com/pre-commit/mirrors-eslint";
        let config = format!(
            "repos:\n\
             -   repo: {BLACK}  # formats\n    rev: 24.3.0\n    hooks:\n    -   id: black\n\
             -   repo: {ESLINT}\n    rev: 'v9.0.0'\n    hooks:\n      - id: eslint\n        \
             additional_dependencies: [eslint@9.0.0, \"eslint-plugin-x@1\"]\n\
             -   repo: local\n    hooks:\n      - id: say\n        entry: echo\n        \
             language: system\n\
             -   repo: meta\n    hooks:\n      - id: check-hooks-apply\n"
        );
        let folder = tree(&[
            (PRE_COMMIT_CONFIG, config.as_str()),
            (".husky/pre-commit", "npx lint-staged\n"),
            ("lefthook.yml", "pre-commit:\n  commands: {}\n"),
        ]);
        // This worker has Node only, and black's hook environment.
        let bin = tempfile::tempdir().unwrap();
        let node = bin
            .path()
            .join(if cfg!(windows) { "node.cmd" } else { "node" });
        std::fs::write(&node, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let store = tempfile::tempdir().unwrap();
        let black = store.path().join("repoabc123");
        std::fs::create_dir_all(black.join("py_env-python3.12")).unwrap();
        std::fs::write(black.join("py_env-python3.12/.install_state_v1"), "{}").unwrap();
        std::fs::write(
            black.join(".pre-commit-hooks.yaml"),
            "- id: black\n  name: black\n  entry: black\n  language: python\n",
        )
        .unwrap();
        // eslint's repository is cloned, but its Node environment isn't set up.
        let eslint = store.path().join("repodef456");
        std::fs::create_dir_all(&eslint).unwrap();
        std::fs::write(
            eslint.join(".pre-commit-hooks.yaml"),
            "-   id: eslint\n    language: node\n",
        )
        .unwrap();
        let eslint_name = format!("{ESLINT}:eslint@9.0.0,eslint-plugin-x@1");
        let db = rusqlite::Connection::open(store.path().join("db.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE repos (repo TEXT NOT NULL, ref TEXT NOT NULL, path TEXT NOT NULL, \
             PRIMARY KEY (repo, ref));",
        )
        .unwrap();
        for (repo, rev, path) in [
            (BLACK, "24.3.0", &black),
            (eslint_name.as_str(), "v9.0.0", &eslint),
        ] {
            let path = path.display().to_string();
            db.execute(
                "INSERT INTO repos VALUES (?1, ?2, ?3)",
                [repo, rev, path.as_str()],
            )
            .unwrap();
        }
        drop(db);
        let worker = Worker {
            path: bin.path().as_os_str().to_owned(),
            pre_commit_home: Some(store.path().to_owned()),
        };

        let files = WorkingTree(folder.path());
        let found = check(detect(&files, None), &files, &worker);
        assert_eq!(tool_of(&found[0]), Some((Tool::PreCommit, false)));
        let environments: Vec<(&str, &str, bool)> = found[0]
            .environments
            .iter()
            .map(|e| (e.repo.as_str(), e.hooks[0].as_str(), e.installed))
            .collect();
        // By repository: pre-commit's mirror before psf.
        assert_eq!(
            environments,
            [
                (eslint_name.as_str(), "eslint", false),
                (BLACK, "black", true),
            ]
        );
        assert_eq!(tool_of(&found[1]), Some((Tool::Node, true)));
        assert_eq!(tool_of(&found[2]), Some((Tool::Lefthook, false)));

        let said = lines(&found);
        let missing: Vec<&str> = said
            .iter()
            .filter(|l| matches!(l, Line::Missing(_)))
            .map(Line::text)
            .collect();
        assert_eq!(
            missing,
            [
                "Git hooks: pre-commit (.pre-commit-config.yaml); it needs pre-commit, which this \
                 machine lacks: install it with: pipx install pre-commit (or pip install \
                 pre-commit)"
                    .to_owned(),
                format!(
                    "Git hooks: pre-commit's hook environment for {eslint_name} at v9.0.0 \
                     (hooks eslint) isn't installed: run pre-commit install-hooks in the folder"
                ),
                "Git hooks: lefthook (lefthook.yml); it needs lefthook, which this machine \
                 lacks: install it with: npm install -g lefthook (or brew install lefthook, or \
                 scoop install lefthook)"
                    .to_owned(),
            ]
        );
        assert!(said.contains(&Line::Ok(
            "Git hooks: husky (.husky/: pre-commit); it needs Node, which this machine has".into()
        )));
        assert_eq!(
            said.last(),
            Some(&Line::Note(
                "Git hooks: or leave hooks out of verify: in the folder's plan conventions, so \
                 its steps don't run them"
                    .into()
            ))
        );
    }
}
