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
//!   [`LEFTHOOK_CONFIGS`]), or only their `-local` variants (see [`LEFTHOOK_LOCAL_CONFIGS`]);
//!   it needs `lefthook`;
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
/// lefthook's local config files, which it merges into its config: a repository that commits
/// only one of them still has a lefthook setup.
pub const LEFTHOOK_LOCAL_CONFIGS: [&str; 15] = [
    "lefthook-local.yml",
    ".lefthook-local.yml",
    ".config/lefthook-local.yml",
    "lefthook-local.yaml",
    ".lefthook-local.yaml",
    ".config/lefthook-local.yaml",
    "lefthook-local.toml",
    ".lefthook-local.toml",
    ".config/lefthook-local.toml",
    "lefthook-local.json",
    ".lefthook-local.json",
    ".config/lefthook-local.json",
    "lefthook-local.jsonc",
    ".lefthook-local.jsonc",
    ".config/lefthook-local.jsonc",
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

/// A git hook setup a repository has. In JSON, its `kind` is `pre-commit`, `husky`, `lefthook`
/// or `hooks-path`, with its fields.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Setup {
    /// pre-commit, with its config file.
    PreCommit { config: String },
    /// husky, with the hooks in its folder.
    Husky { hooks: Vec<String> },
    /// lefthook, with its config file: its main one, or else the local one it has.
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
    let mut lefthook = LEFTHOOK_CONFIGS.iter().chain(&LEFTHOOK_LOCAL_CONFIGS);
    if let Some(config) = lefthook.find(|c| files.read(c).is_some()) {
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

/// A repository file a hook setup's pre-commit or commit-msg hooks run as a command or script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// Its path in the repository's tree.
    pub path: String,
    /// The hook runs it only from the repository (a pre-commit `language: script` entry), so
    /// the base commit must have it. Other commands name a repository file only where the
    /// repository has it: `node_modules/.bin/eslint` is installed, not committed.
    pub required: bool,
}

/// Programs that run the script their first other argument names.
const INTERPRETERS: [&str; 13] = [
    ".",
    "source",
    "sh",
    "bash",
    "dash",
    "zsh",
    "python",
    "python3",
    "node",
    "ruby",
    "perl",
    "pwsh",
    "powershell",
];
/// The extensions of scripts an interpreter runs, which name a file without a `/`.
const SCRIPT_EXTENSIONS: [&str; 10] = [
    "sh", "bash", "py", "js", "mjs", "cjs", "ts", "rb", "pl", "ps1",
];
/// Shell words before a command that aren't its program.
const SHELL_PREFIXES: [&str; 10] = [
    "if", "then", "else", "elif", "do", "exec", "!", "command", "time", "env",
];
/// The shells whose scripts the hooks check reads for the scripts they run in turn.
const SHELLS: [&str; 4] = ["sh", "bash", "dash", "zsh"];

/// Whether shell word `word` sets a variable for the command after it (`CI=1`).
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `word` as a path in the repository's tree, if it names one: `./lint.sh` or
/// `scripts/lint.sh`, or with `bare`, a script's name alone (`lint.py`). Words a shell would
/// expand, or with quotes left in them, name none.
fn repo_word(word: &str, bare: bool) -> Option<String> {
    let word = ['"', '\'']
        .iter()
        .find_map(|q| word.strip_prefix(*q).and_then(|w| w.strip_suffix(*q)))
        .unwrap_or(word);
    if word.chars().any(|c| "$`{}*?[]<>=;&|\"'()~\\".contains(c)) {
        return None;
    }
    let dotted = word.starts_with("./");
    let mut path = word;
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    let script = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SCRIPT_EXTENSIONS.contains(&e));
    if !(dotted || path.contains('/') || bare && script) {
        return None;
    }
    tree_path(path).map(str::to_owned)
}

/// The repository file command line `command` runs, if it runs one: its program, when that is
/// a path in the repository (`./lint.sh`, `scripts/lint.sh`), or the script an interpreter it
/// starts runs (`sh scripts/lint.sh`, `python tools/check.py`), after the variables it sets
/// (`CI=1 sh scripts/lint.sh`).
fn command_script(command: &str) -> Option<String> {
    let mut words = command
        .split_whitespace()
        .skip_while(|w| SHELL_PREFIXES.contains(w) || is_assignment(w));
    let first = words.next()?;
    let name = first.rsplit('/').next().unwrap_or(first);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if INTERPRETERS.contains(&name) {
        repo_word(words.find(|w| !w.starts_with('-'))?, true)
    } else {
        repo_word(first, false)
    }
}

/// Whether a pre-commit hook in the stages `stages` (or else the config's `default`, or else
/// every stage) runs at a commit: as a pre-commit or a commit-msg hook.
fn at_commit(stages: Option<&Yaml>, default: Option<&Yaml>) -> bool {
    let Some(stages) = stages.or(default) else {
        return true;
    };
    let items = match stages {
        Yaml::Text(one) => vec![one.as_str()],
        other => other.items().iter().filter_map(Yaml::text).collect(),
    };
    items
        .iter()
        .any(|s| matches!(*s, "pre-commit" | "commit" | "commit-msg"))
}

/// The `run` commands under `value`, at any depth: lefthook's `commands` and `jobs`.
fn runs_in<'a>(value: &'a Yaml, runs: &mut Vec<&'a str>) {
    match value {
        Yaml::Map(entries) => {
            for (key, value) in entries {
                match (key.as_str(), value) {
                    ("run", Yaml::Text(run)) => runs.push(run),
                    _ => runs_in(value, runs),
                }
            }
        }
        Yaml::List(items) => items.iter().for_each(|item| runs_in(item, runs)),
        Yaml::Text(_) => {}
    }
}

/// The repository files the pre-commit and commit-msg hooks of `setup`, of the repository
/// whose files are `files`, run as a command or script:
/// - pre-commit: the `entry` of each local hook at those stages; a `language: script` entry's
///   program is always a repository file, which pre-commit takes from the repository's root;
/// - lefthook: each `run` command of its YAML config and local configs, and the YAML files
///   they extend;
/// - husky and a `core.hooksPath` folder: each command line of their hook scripts.
///
/// A command names one when its program is a path (`./lint.sh`, `scripts/lint.sh`), or an
/// interpreter's script is (`sh scripts/lint.sh`, `python check.py`).
pub fn scripts(setup: &Setup, files: &dyn Files) -> Vec<Script> {
    let mut found: Vec<Script> = Vec::new();
    let mut add = |path: String, required: bool| match found.iter_mut().find(|s| s.path == path) {
        Some(known) => known.required |= required,
        None => found.push(Script { path, required }),
    };
    match setup {
        Setup::PreCommit { config } => {
            let config = yaml(&files.read(config).unwrap_or_default());
            let default = config.get("default_stages");
            for repo in config.get("repos").map(Yaml::items).unwrap_or_default() {
                if repo.get("repo").and_then(Yaml::text) != Some("local") {
                    continue;
                }
                for hook in repo.get("hooks").map(Yaml::items).unwrap_or_default() {
                    if !at_commit(hook.get("stages"), default) {
                        continue;
                    }
                    let entry = hook.get("entry").and_then(Yaml::text).unwrap_or_default();
                    if hook.get("language").and_then(Yaml::text) == Some("script") {
                        let mut program = entry.split_whitespace().next().unwrap_or_default();
                        while let Some(rest) = program.strip_prefix("./") {
                            program = rest;
                        }
                        if let Some(path) = tree_path(program) {
                            add(path.to_owned(), true);
                        }
                        continue;
                    }
                    let args: Vec<&str> = hook
                        .get("args")
                        .map(Yaml::items)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Yaml::text)
                        .collect();
                    let command = std::iter::once(entry).chain(args).collect::<Vec<_>>();
                    if let Some(path) = command_script(&command.join(" ")) {
                        add(path, false);
                    }
                }
            }
        }
        Setup::Lefthook { .. } => {
            for (_, config) in lefthook_yaml(files) {
                let mut runs = Vec::new();
                for hook in ["pre-commit", "commit-msg"] {
                    if let Some(value) = config.get(hook) {
                        runs_in(value, &mut runs);
                    }
                }
                for run in runs {
                    for command in run.split(['\n', ';', '|', '&']) {
                        if let Some(path) = command_script(command) {
                            add(path, false);
                        }
                    }
                }
            }
        }
        Setup::Husky { hooks } | Setup::HooksPath { hooks, .. } => {
            let folder = match setup {
                Setup::HooksPath { folder, .. } => folder.as_str(),
                _ => HUSKY_DIR,
            };
            for hook in hooks
                .iter()
                .filter(|h| *h == "pre-commit" || *h == "commit-msg")
            {
                let text = files.read(&format!("{folder}/{hook}")).unwrap_or_default();
                for path in shell_commands(&text) {
                    add(path, false);
                }
            }
        }
    }
    found
}

/// The repository files the command lines of shell script `text` run (see [`scripts`]).
fn shell_commands(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        for command in line.split([';', '|', '&']) {
            if let Some(path) = command_script(command)
                && !found.contains(&path)
            {
                found.push(path);
            }
        }
    }
    found
}

/// The repository files repository script `path`, whose text is `text`, runs in turn when it
/// is a shell script (a shell's extension, or its first line names a shell): `sh
/// scripts/outer.sh` runs what `scripts/outer.sh` runs. None for other scripts.
pub fn script_runs(path: &str, text: &str) -> Vec<String> {
    if text.contains('\0') {
        return Vec::new();
    }
    let shell = match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some(extension) => SHELLS.contains(&extension),
        None => text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("#!"))
            .and_then(|line| {
                line.split_whitespace()
                    .map(|w| w.rsplit('/').next().unwrap_or(w))
                    .find(|w| *w != "env" && *w != "-S")
            })
            .is_some_and(|program| SHELLS.contains(&program)),
    };
    if shell {
        shell_commands(text)
    } else {
        Vec::new()
    }
}

/// Why the hooks check can't take the lefthook setup of the repository whose files are
/// `files` from its base branch, if it can't: it reads only lefthook's YAML configs, and the
/// files they name in `extends`, for the scripts their hooks run, so a TOML or JSON config,
/// an `extends` of a file that isn't YAML, or one with a glob, would let a script the step
/// changed run.
pub fn lefthook_unsupported(files: &dyn Files) -> Vec<String> {
    let mut why = Vec::new();
    for name in LEFTHOOK_CONFIGS
        .iter()
        .chain(&LEFTHOOK_LOCAL_CONFIGS)
        .filter(|c| !is_yaml(c))
    {
        if files.read(name).is_some() {
            why.push(format!("`{name}` isn't YAML"));
        }
    }
    for (path, config) in lefthook_yaml(files) {
        for extended in lefthook_extends(&config) {
            if has_glob(&extended) {
                why.push(format!("`{path}` extends `{extended}`, a glob"));
            } else if !is_yaml(&extended) {
                why.push(format!("`{path}` extends `{extended}`, which isn't YAML"));
            }
        }
    }
    why
}

/// The folders lefthook runs scripts from when its config names none (`source_dir`,
/// `source_dir_local`).
const LEFTHOOK_SOURCE_DIRS: [&str; 2] = [".lefthook", ".lefthook-local"];
/// The most lefthook YAML configs read, following `extends`.
const MAX_LEFTHOOK_CONFIGS: usize = 64;

fn is_yaml(path: &str) -> bool {
    path.ends_with(".yml") || path.ends_with(".yaml")
}

fn has_glob(path: &str) -> bool {
    path.contains(['*', '?', '['])
}

/// The paths a lefthook config `config` extends, as written, without a leading `./`.
fn lefthook_extends(config: &Yaml) -> Vec<String> {
    let items = match config.get("extends") {
        Some(Yaml::Text(one)) => vec![one.as_str()],
        Some(other) => other.items().iter().filter_map(Yaml::text).collect(),
        None => Vec::new(),
    };
    items
        .into_iter()
        .map(|item| {
            let mut item = item.trim();
            while let Some(rest) = item.strip_prefix("./") {
                item = rest;
            }
            item.trim_end_matches('/').to_owned()
        })
        .filter(|item| !item.is_empty())
        .collect()
}

/// lefthook's YAML configs of the repository whose files are `files`, with their paths: its
/// config and local configs, and the YAML files they extend, at any depth.
fn lefthook_yaml(files: &dyn Files) -> Vec<(String, Yaml)> {
    let mut queue: Vec<String> = LEFTHOOK_CONFIGS
        .iter()
        .chain(&LEFTHOOK_LOCAL_CONFIGS)
        .filter(|c| is_yaml(c))
        .map(|c| c.to_string())
        .collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < queue.len() && found.len() < MAX_LEFTHOOK_CONFIGS {
        let path = queue[at].clone();
        at += 1;
        let Some(text) = files.read(&path) else {
            continue;
        };
        let config = yaml(&text);
        for extended in lefthook_extends(&config) {
            if is_yaml(&extended)
                && !has_glob(&extended)
                && tree_path(&extended).is_some()
                && !queue.contains(&extended)
            {
                queue.push(extended);
            }
        }
        found.push((path, config));
    }
    found
}

/// The paths of the repository whose files are `files` that its lefthook setup reads its
/// config or runs scripts from, which the hooks check takes from the base branch: every config
/// and local config name lefthook looks for (so a config only the step has is replaced by
/// none), the files its YAML configs extend (the folder before a glob), and its script folders
/// (`source_dir` and `source_dir_local`, else `.lefthook` and `.lefthook-local`).
pub fn lefthook_paths(files: &dyn Files) -> Vec<String> {
    let mut paths: Vec<String> = LEFTHOOK_CONFIGS
        .iter()
        .chain(&LEFTHOOK_LOCAL_CONFIGS)
        .chain(&LEFTHOOK_SOURCE_DIRS)
        .map(|p| p.to_string())
        .collect();
    let mut add = |path: &str| {
        if let Some(path) = tree_path(path)
            && !paths.iter().any(|p| p == path)
        {
            paths.push(path.to_owned());
        }
    };
    for (_, config) in lefthook_yaml(files) {
        for extended in lefthook_extends(&config) {
            if !has_glob(&extended) {
                add(&extended);
            } else if let Some((folder, _)) = extended
                .split_once(['*', '?', '['])
                .and_then(|(before, _)| before.rsplit_once('/'))
            {
                add(folder);
            }
        }
        for key in ["source_dir", "source_dir_local"] {
            if let Some(folder) = config.get(key).and_then(Yaml::text) {
                let mut folder = folder.trim();
                while let Some(rest) = folder.strip_prefix("./") {
                    folder = rest;
                }
                add(folder.trim_end_matches('/'));
            }
        }
    }
    paths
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

/// The hook setups of a repository as the connect API's result gives them to the web UI (the
/// checks stage's `detail.hooks`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    /// Each hook setup it has: empty when it has none.
    pub setups: Vec<Shown>,
    /// Why its setups couldn't be read, when they couldn't: `setups` is then empty, and doesn't
    /// mean it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A hook setup in a [`Report`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Shown {
    /// Its `kind` and fields (see [`Setup`]).
    #[serde(flatten)]
    pub setup: Setup,
    /// It in words (see [`Setup::describe`]).
    pub text: String,
    /// The tool its hooks need (`pre-commit`, `lefthook`, `Node`); `None`: none.
    pub tool: Option<&'static str>,
    /// This machine has that tool, or its hooks need none.
    pub has_tool: bool,
}

impl Report {
    /// `found` for the web UI.
    pub fn of(found: &[Readiness]) -> Self {
        let setups = found
            .iter()
            .map(|ready| Shown {
                setup: ready.setup.clone(),
                text: ready.setup.describe(),
                tool: ready.tool.as_ref().map(|(tool, _)| tool.name()),
                has_tool: ready.tool.as_ref().is_none_or(|(_, at)| at.is_some()),
            })
            .collect();
        Self {
            setups,
            error: None,
        }
    }
}

/// What Connect and doctor say of the hook setups of the clone at `folder`: those committed at
/// its HEAD, with the `core.hooksPath` its config sets, and what `worker` lacks of them.
pub fn folder_lines(folder: &Path, worker: &Worker) -> Vec<Line> {
    folder_report(folder, worker).1
}

/// The hook setups of the clone at `folder` (see [`folder_lines`]), for the connect API's
/// result, and its lines.
pub fn folder_report(folder: &Path, worker: &Worker) -> (Report, Vec<Line>) {
    let tree = match GitTree::open(folder, "HEAD") {
        Ok(tree) => tree,
        Err(e) => {
            let report = Report {
                setups: Vec::new(),
                error: Some(format!("{e:#}")),
            };
            return (
                report,
                vec![Line::Note(format!("Git hooks: not read: {e:#}"))],
            );
        }
    };
    let setups = detect(&tree, configured_hooks_path(folder).as_deref());
    let found = check(setups, &tree, worker);
    (Report::of(&found), lines(&found))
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

    /// Issue #2523: the repository files each setup's pre-commit and commit-msg hooks run as a
    /// command or script, which the hooks check takes from the base branch: a pre-commit
    /// `language: script` entry always names one; other commands name one when their program,
    /// or an interpreter's script, is a path. Hooks at other stages, remote hooks and programs
    /// on the PATH name none.
    #[test]
    fn the_scripts_each_setups_hooks_run_are_found() {
        let script = |path: &str, required: bool| Script {
            path: path.into(),
            required,
        };
        let pre_commit = "repos:\n\
            - repo: https://github.com/psf/black\n\
            \x20 rev: 24.1.0\n\
            \x20 hooks:\n\
            \x20   - id: black\n\
            \x20     entry: ./remote.sh\n\
            - repo: local\n\
            \x20 hooks:\n\
            \x20   - id: lint\n\
            \x20     entry: tools/lint.sh --strict\n\
            \x20     language: script\n\
            \x20   - id: check\n\
            \x20     entry: python\n\
            \x20     args: [scripts/check.py]\n\
            \x20     language: system\n\
            \x20   - id: eslint\n\
            \x20     entry: ./node_modules/.bin/eslint\n\
            \x20     language: system\n\
            \x20   - id: black\n\
            \x20     entry: black\n\
            \x20     language: system\n\
            \x20   - id: push-only\n\
            \x20     entry: ./scripts/push.sh\n\
            \x20     language: system\n\
            \x20     stages: [pre-push]\n";
        let lefthook = "pre-commit:\n\
            \x20 commands:\n\
            \x20   lint:\n\
            \x20     run: ./scripts/lint.sh {staged_files}\n\
            \x20   fmt:\n\
            \x20     run: npx prettier --check {staged_files}\n\
            pre-push:\n\
            \x20 commands:\n\
            \x20   test:\n\
            \x20     run: ./scripts/test.sh\n";
        let lefthook_local = "commit-msg:\n\
            \x20 jobs:\n\
            \x20   - run: node tools/commitlint.mjs {1}\n";
        let husky = "#!/bin/sh\n\
            . \"$(dirname -- \"$0\")/_/husky.sh\"\n\
            # ./commented.sh\n\
            npx lint-staged && sh scripts/secrets.sh\n";
        let files = tree(&[
            (PRE_COMMIT_CONFIG, pre_commit),
            ("lefthook.yml", lefthook),
            ("lefthook-local.yml", lefthook_local),
            (".husky/pre-commit", husky),
            (
                ".githooks/commit-msg",
                "#!/bin/sh\nexec ./scripts/msg.sh \"$1\"\n",
            ),
        ]);
        let files = WorkingTree(files.path());
        let found = detect(&files, Some(".githooks"));
        let scripts: Vec<Vec<Script>> = found.iter().map(|s| scripts(s, &files)).collect();
        assert_eq!(
            scripts,
            [
                vec![
                    script("tools/lint.sh", true),
                    script("scripts/check.py", false),
                    script("node_modules/.bin/eslint", false),
                ],
                vec![script("scripts/secrets.sh", false)],
                vec![
                    script("scripts/lint.sh", false),
                    script("tools/commitlint.mjs", false),
                ],
                vec![script("scripts/msg.sh", false)],
            ]
        );
    }

    /// Issue #2523: a command that sets variables first still names the script it runs, and a
    /// shell script names the scripts it runs in turn; other scripts name none.
    #[test]
    fn scripts_run_after_variables_or_by_a_shell_script_are_found() {
        for command in [
            "CI=1 sh scripts/lint.sh",
            "env FOO=bar ./scripts/lint.sh --all",
            "if CI=1 _X=2 bash scripts/lint.sh",
        ] {
            assert_eq!(
                command_script(command).as_deref(),
                Some("scripts/lint.sh"),
                "{command}"
            );
        }
        let outer = "#!/usr/bin/env bash\n\
            # sh scripts/commented.sh\n\
            set -e\n\
            sh scripts/inner.sh && CI=1 ./tools/check.sh\n";
        let both = ["scripts/inner.sh", "tools/check.sh"];
        assert_eq!(script_runs("scripts/outer.sh", outer), both);
        assert_eq!(script_runs("scripts/outer", outer), both);
        assert_eq!(
            script_runs("scripts/outer.sh", "sh scripts/inner.sh\n"),
            ["scripts/inner.sh"]
        );
        for (path, text) in [
            (
                "tools/check.py",
                "#!/usr/bin/env python3\nsh scripts/inner.sh\n",
            ),
            ("tools/check", "#!/usr/bin/env node\nsh scripts/inner.sh\n"),
            ("tools/lint", "sh scripts/inner.sh\n"),
            ("tools/lint.sh", "sh scripts/inner.sh\0\n"),
        ] {
            assert!(script_runs(path, text).is_empty(), "{path}");
        }
    }

    /// Issue #2523: the hooks check reads only lefthook's YAML configs, and the YAML files they
    /// extend by name, for the scripts their hooks run; a TOML or JSON config, or an `extends`
    /// with a glob or of a file that isn't YAML, is a setup it can't take from the base branch.
    #[test]
    fn lefthook_configs_the_check_cannot_read_are_named() {
        let yaml_only = tree(&[
            ("lefthook.yml", "extends:\n  - ./shared/base.yml\n"),
            ("shared/base.yml", "pre-commit: {}\n"),
        ]);
        assert!(lefthook_unsupported(&WorkingTree(yaml_only.path())).is_empty());

        let files = tree(&[
            ("lefthook.toml", "[pre-commit]\n"),
            (".config/lefthook-local.json", "{}\n"),
            (
                "lefthook.yml",
                "extends:\n  - presets/*.yml\n  - shared/base.toml\n",
            ),
        ]);
        assert_eq!(
            lefthook_unsupported(&WorkingTree(files.path())),
            [
                "`lefthook.toml` isn't YAML",
                "`.config/lefthook-local.json` isn't YAML",
                "`lefthook.yml` extends `presets/*.yml`, a glob",
                "`lefthook.yml` extends `shared/base.toml`, which isn't YAML",
            ]
        );
    }

    /// Issue #2523: the paths a lefthook setup reads, which the hooks check takes from the base
    /// branch: every config name lefthook looks for, the files its configs extend (at any
    /// depth, and the folder before a glob) and the script folders they name.
    #[test]
    fn lefthook_paths_name_every_config_the_files_it_extends_and_its_script_folders() {
        let files = tree(&[
            (
                ".lefthook.yml",
                "extends:\n  - ./shared/base.yml\n  - presets/*.yml\nsource_dir: tools/hooks/\n",
            ),
            (
                "shared/base.yml",
                "extends: [more.yml]\nsource_dir_local: local-hooks\n",
            ),
            ("more.yml", "extends:\n  - ../outside.yml\n"),
        ]);
        let paths = lefthook_paths(&WorkingTree(files.path()));
        for name in LEFTHOOK_CONFIGS
            .iter()
            .chain(&LEFTHOOK_LOCAL_CONFIGS)
            .chain(&LEFTHOOK_SOURCE_DIRS)
        {
            assert!(paths.iter().any(|p| p == name), "{name} not in {paths:?}");
        }
        let known =
            LEFTHOOK_CONFIGS.len() + LEFTHOOK_LOCAL_CONFIGS.len() + LEFTHOOK_SOURCE_DIRS.len();
        assert_eq!(
            &paths[known..],
            [
                "shared/base.yml",
                "presets",
                "tools/hooks",
                "more.yml",
                "local-hooks"
            ]
        );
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
        // A local config alone is a lefthook setup too; with a main one, the main one names it.
        for config in LEFTHOOK_LOCAL_CONFIGS {
            let local = tree(&[(config, "pre-commit:\n  commands: {}\n")]);
            assert_eq!(
                detect(&WorkingTree(local.path()), None),
                [Setup::Lefthook {
                    config: config.into()
                }],
                "{config}"
            );
            std::fs::write(local.path().join(".lefthook.yml"), "pre-push: {}\n").unwrap();
            assert_eq!(
                detect(&WorkingTree(local.path()), None),
                [Setup::Lefthook {
                    config: ".lefthook.yml".into()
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
        let (report, said) = folder_report(none.path(), &Worker::default());
        assert_eq!(report, Report::default());
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::json!({ "setups": [] })
        );
        assert_eq!(
            texts(&said),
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
    fn the_connect_report_names_every_hook_setup_committed_at_head() {
        let clone = repo(&[
            (PRE_COMMIT_CONFIG, "repos: []\n"),
            (".husky/pre-commit", "npx lint-staged\n"),
            ("lefthook-local.yml", "pre-commit:\n  commands: {}\n"),
            (".githooks/commit-msg", "#!/bin/sh\nexit 0\n"),
        ]);
        git_in(clone.path(), &["config", "core.hooksPath", ".githooks"]);
        // A config only in the working tree isn't the commit's.
        std::fs::write(clone.path().join("lefthook.yml"), "pre-push: {}\n").unwrap();
        let (report, said) = folder_report(clone.path(), &Worker::default());
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::json!({ "setups": [
                {
                    "kind": "pre-commit",
                    "config": ".pre-commit-config.yaml",
                    "text": "pre-commit (.pre-commit-config.yaml)",
                    "tool": "pre-commit",
                    "has_tool": false,
                },
                {
                    "kind": "husky",
                    "hooks": ["pre-commit"],
                    "text": "husky (.husky/: pre-commit)",
                    "tool": "Node",
                    "has_tool": false,
                },
                {
                    "kind": "lefthook",
                    "config": "lefthook-local.yml",
                    "text": "lefthook (lefthook-local.yml)",
                    "tool": "lefthook",
                    "has_tool": false,
                },
                {
                    "kind": "hooks-path",
                    "folder": ".githooks",
                    "hooks": ["commit-msg"],
                    "text": "core.hooksPath .githooks/ (commit-msg)",
                    "tool": null,
                    "has_tool": true,
                },
            ]})
        );
        assert!(
            texts(&said).contains(
                &"Git hooks: core.hooksPath .githooks/ (commit-msg); its hooks need no hook tool"
            ),
            "{said:?}"
        );

        // A clone whose HEAD can't be read: the report says why, not that it has none.
        let empty = tree(&[("README.md", "# App\n")]);
        git_in(empty.path(), &["init", "-q"]);
        let (report, said) = folder_report(empty.path(), &Worker::default());
        assert!(report.setups.is_empty());
        assert!(report.error.is_some(), "{report:?}");
        assert!(
            said[0].text().starts_with("Git hooks: not read: "),
            "{said:?}"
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
