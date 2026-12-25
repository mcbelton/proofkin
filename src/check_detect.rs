//! Checks proposed from a folder's files (issue #1152). When a repository is linked or a
//! folder shared, Proofkin reads its build files (Node, Python, Go, .NET, Java, Rust and a
//! Makefile) and the `run:` steps of its CI workflows, and proposes checks, each saying
//! where it came from. The owner keeps, edits or drops each one: nothing runs and nothing is
//! added before they accept. Try checks ([`try_checks`]) runs the accepted ones once on the
//! folder's default branch, and a check that failed there is left out unless the owner keeps
//! it anyway ([`kept_after_try`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::evidence::{CheckResult, run_check};
use crate::worktree::Worktree;

/// A check proposed from a folder's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub name: String,
    pub command: String,
    /// Where it came from: `package.json script "test" (pnpm, from pnpm-lock.yaml)`.
    pub source: String,
}

/// The checks proposed for the folder at `dir`, for this machine's shell.
pub fn detect(dir: &Path) -> Vec<Proposal> {
    detect_for(dir, cfg!(windows))
}

/// The checks proposed for the folder at `dir`, for a Windows machine's shell (`windows`) or
/// another's: its build files' checks first, then the steps of its CI workflows that run
/// something they don't.
pub fn detect_for(dir: &Path, windows: bool) -> Vec<Proposal> {
    let mut found = Found::default();
    node(dir, &mut found);
    python(dir, windows, &mut found);
    go(dir, &mut found);
    dotnet(dir, &mut found);
    java(dir, windows, &mut found);
    rust(dir, &mut found);
    make(dir, &mut found);
    workflows(dir, &mut found);
    found.proposals
}

/// `proposals` less those a check of `existing` already runs, each renamed (`test-2`) if an
/// existing check has its name: what the owner is asked about for a folder with checks.
pub fn new_to(existing: &BTreeMap<String, String>, proposals: Vec<Proposal>) -> Vec<Proposal> {
    let mut found = Found {
        names: existing.keys().cloned().collect(),
        commands: existing.values().map(|c| c.trim().to_owned()).collect(),
        ..Found::default()
    };
    for p in proposals {
        found.add(&p.name, None, p.command, p.source);
    }
    found.proposals
}

/// What Try checks did: where the checks ran and each one's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tried {
    /// `main at 1a2b3c4, in a clean checkout`, or the folder as it is.
    pub on: String,
    pub results: Vec<CheckResult>,
}

/// Runs `checks` once each on this machine, as Try checks does: in a clean checkout of the
/// commit the folder at `folder` is on (a linked repository's default branch), made under
/// `worktrees` and removed after, without the folder's uncommitted changes; in the folder as
/// it is if it has no commit to check out (it isn't a git repository). Nothing is saved.
pub async fn try_checks(
    folder: &Path,
    worktrees: &Path,
    checks: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<Tried> {
    if checks.is_empty() {
        bail!("pick at least one check to try");
    }
    let mut results = Vec::new();
    let Ok((commit, prefix)) = Worktree::check_base(folder).await else {
        for (name, command) in checks {
            results.push(run_check(name, command, folder, timeout).await);
        }
        return Ok(Tried {
            on: "the folder as it is (it has no git commit to check out)".to_owned(),
            results,
        });
    };
    let branch = Worktree::head_of(folder)
        .await
        .map(|(branch, _)| branch)
        .unwrap_or_else(|_| "HEAD".to_owned());
    let checkout = Worktree::for_check(folder, worktrees, &commit).await?;
    let dir = checkout.path.join(&prefix);
    for (name, command) in checks {
        results.push(run_check(name, command, &dir, timeout).await);
    }
    Ok(Tried {
        on: format!(
            "{branch} at {}, in a clean checkout",
            &commit[..commit.len().min(7)]
        ),
        results,
    })
}

/// What Try checks leaves of the checks the owner accepted: those that passed (or weren't
/// tried) and the failing ones in `keep_failing`, which the owner chose to keep anyway; and
/// the names of the failing ones it left out. A check that fails on the default branch is
/// never added silently.
pub fn kept_after_try(
    accepted: &BTreeMap<String, String>,
    results: &[CheckResult],
    keep_failing: &[String],
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut kept = BTreeMap::new();
    let mut left_out = Vec::new();
    for (name, command) in accepted {
        let failed = results.iter().any(|r| &r.name == name && !r.passed);
        if failed && !keep_failing.contains(name) {
            left_out.push(name.clone());
        } else {
            kept.insert(name.clone(), command.clone());
        }
    }
    (kept, left_out)
}

/// The proposals so far, with the names and commands taken.
#[derive(Default)]
struct Found {
    proposals: Vec<Proposal>,
    names: Vec<String>,
    commands: Vec<String>,
}

impl Found {
    /// Proposes `command` as check `name`, unless a check runs it already. A name taken
    /// becomes `<prefix>-<name>` if there is a prefix, then gets a number (`test-2`).
    fn add(&mut self, name: &str, prefix: Option<&str>, command: String, source: String) {
        let command = command.trim().to_owned();
        if command.is_empty() || self.commands.contains(&command) {
            return;
        }
        let taken = |n: &str| self.names.iter().any(|t| t == n) || crate::spec::is_built_in(n);
        let mut name = clip(name, 64);
        if taken(&name)
            && let Some(prefix) = prefix
        {
            name = clip(&format!("{prefix}-{name}"), 64);
        }
        let base = clip(&name, 60);
        let mut n = 2;
        while taken(&name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        self.names.push(name.clone());
        self.commands.push(command.clone());
        self.proposals.push(Proposal {
            name,
            command,
            source,
        });
    }
}

/// `name` cut to `max` characters, without a dangling `-`.
fn clip(name: &str, max: usize) -> String {
    let cut: String = name.chars().take(max).collect();
    cut.trim_end_matches('-').to_owned()
}

/// Files bigger than this aren't read.
const MAX_READ: u64 = 1 << 20;

/// The text of file `rel` in `dir`, if it is a file of at most [`MAX_READ`] bytes.
fn read(dir: &Path, rel: &str) -> Option<String> {
    let path = dir.join(rel);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_READ {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn has(dir: &Path, rel: &str) -> bool {
    dir.join(rel).is_file()
}

/// The names of the files in `dir`, sorted.
fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// Folders never searched for project files.
const SKIP_DIRS: [&str; 10] = [
    "node_modules",
    "bin",
    "obj",
    "target",
    "vendor",
    "dist",
    "build",
    "out",
    "venv",
    "packages",
];
/// At most this many files are listed in a folder's tree.
const MAX_FILES: usize = 5_000;

/// The files in `dir` and its folders `depth` levels down (1: just `dir`), as relative paths
/// with `/`, sorted; hidden and build folders are left out.
fn files_within(dir: &Path, depth: usize) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = vec![(dir.to_path_buf(), String::new(), 1)];
    while let Some((path, rel, level)) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else {
                continue;
            };
            let rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if kind.is_dir() {
                if level < depth && !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                    folders.push((entry.path(), rel, level + 1));
                }
            } else if kind.is_file() && files.len() < MAX_FILES {
                files.push(rel);
            }
        }
    }
    files.sort();
    files
}

/// Whether `text` mentions `word` on its own (`pytest` in `pytest-cov`, not in `mypytest`).
fn mentions(text: &str, word: &str) -> bool {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    text.match_indices(word).any(|(at, _)| {
        !part(text[..at].chars().next_back()) && !part(text[at + word.len()..].chars().next())
    })
}

/// The lockfiles that name a Node project's package manager, in the order they are looked for.
const NODE_LOCKFILES: [(&str, &str); 5] = [
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("package-lock.json", "npm"),
];
/// The scripts of a package.json proposed as checks, in this order.
const NODE_SCRIPTS: [&str; 4] = ["test", "lint", "build", "typecheck"];
/// What `npm init` puts in a package's test script, which fails by design.
const NPM_PLACEHOLDER: &str = "no test specified";

/// package.json's `test`, `lint`, `build` and `typecheck` scripts, each run with the package
/// manager its lockfile names after installing what the lockfile pins (a clean checkout has
/// no `node_modules`).
fn node(dir: &Path, found: &mut Found) {
    let Some(package) = read(dir, "package.json")
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return;
    };
    let Some(scripts) = package.get("scripts").and_then(|s| s.as_object()) else {
        return;
    };
    let lockfile = NODE_LOCKFILES.iter().find(|(file, _)| has(dir, file));
    let declared = package
        .get("packageManager")
        .and_then(|m| m.as_str())
        .and_then(|m| m.split('@').next())
        .filter(|m| ["npm", "pnpm", "yarn", "bun"].contains(m));
    let (manager, why) = match (lockfile, declared) {
        (Some((file, manager)), _) => (*manager, format!("from {file}")),
        (None, Some(manager)) => (manager, "from its packageManager".to_owned()),
        (None, None) => ("npm", "no lockfile".to_owned()),
    };
    let locked = lockfile.is_some();
    let install = match manager {
        "pnpm" if locked => "pnpm install --frozen-lockfile",
        "yarn" if locked && has(dir, ".yarnrc.yml") => "yarn install --immutable",
        "yarn" if locked => "yarn install --frozen-lockfile",
        "bun" if locked => "bun install --frozen-lockfile",
        "pnpm" => "pnpm install",
        "yarn" => "yarn install",
        "bun" => "bun install",
        _ if locked => "npm ci --no-audit --no-fund",
        _ => "npm install --no-audit --no-fund",
    };
    for script in NODE_SCRIPTS {
        let Some(body) = scripts.get(script).and_then(|s| s.as_str()) else {
            continue;
        };
        if body.trim().is_empty() || body.contains(NPM_PLACEHOLDER) {
            continue;
        }
        let run = match (manager, script) {
            ("bun", _) => format!("bun run {script}"),
            (_, "test") => format!("{manager} test"),
            _ => format!("{manager} run {script}"),
        };
        found.add(
            script,
            Some("node"),
            format!("{install} && {run}"),
            format!("package.json script \"{script}\" ({manager}, {why})"),
        );
    }
}

/// pytest, ruff and mypy as pyproject.toml names them (run with uv or Poetry if it locks the
/// project), else tox (tox.ini), else pytest if a requirements file lists it.
fn python(dir: &Path, windows: bool, found: &mut Found) {
    let python = if windows { "python" } else { "python3" };
    let runner = if has(dir, "uv.lock") {
        Some(("uv run", " (uv, from uv.lock)"))
    } else if has(dir, "poetry.lock") {
        Some(("poetry run", " (Poetry, from poetry.lock)"))
    } else {
        None
    };
    let run = |tool: &str, args: &str| match runner {
        Some((run, _)) => format!("{run} {tool}{args}"),
        None => format!("{python} -m {tool}{args}"),
    };
    let how = runner.map_or("", |(_, how)| how);
    let mut tested = false;
    if let Some(text) = read(dir, "pyproject.toml") {
        for (tool, name, args) in [
            ("pytest", "test", ""),
            ("ruff", "lint", " check ."),
            ("mypy", "typecheck", " ."),
        ] {
            if mentions(&text, tool) {
                found.add(
                    name,
                    Some("python"),
                    run(tool, args),
                    format!("pyproject.toml names {tool}{how}"),
                );
                tested |= tool == "pytest";
            }
        }
    }
    if !tested && has(dir, "pytest.ini") {
        found.add(
            "test",
            Some("python"),
            run("pytest", ""),
            format!("pytest.ini{how}"),
        );
        tested = true;
    }
    if !tested && has(dir, "tox.ini") {
        found.add(
            "test",
            Some("python"),
            "tox".to_owned(),
            "tox.ini".to_owned(),
        );
        tested = true;
    }
    if !tested {
        let mut files: Vec<String> = files_in(dir)
            .into_iter()
            .filter(|f| f.starts_with("requirements") && f.ends_with(".txt"))
            .collect();
        files.extend(
            files_in(&dir.join("requirements"))
                .into_iter()
                .filter(|f| f.ends_with(".txt"))
                .map(|f| format!("requirements/{f}")),
        );
        if let Some(file) = files
            .iter()
            .find(|f| read(dir, f).is_some_and(|text| mentions(&text, "pytest")))
        {
            found.add(
                "test",
                Some("python"),
                run("pytest", ""),
                format!("{file} lists pytest"),
            );
        }
    }
}

/// `go vet ./...` and `go test ./...` for a Go module.
fn go(dir: &Path, found: &mut Found) {
    if !has(dir, "go.mod") {
        return;
    }
    found.add(
        "lint",
        Some("go"),
        "go vet ./...".to_owned(),
        "go.mod (go vet)".to_owned(),
    );
    found.add(
        "test",
        Some("go"),
        "go test ./...".to_owned(),
        "go.mod (go test)".to_owned(),
    );
}

/// `dotnet build` and `dotnet test`: of the only solution or project at the top, else of the
/// only solution within three levels, else of the only project and of each test project.
fn dotnet(dir: &Path, found: &mut Found) {
    let files = files_within(dir, 3);
    let ends = |f: &str, exts: &[&str]| exts.iter().any(|e| f.ends_with(e));
    let solutions: Vec<&String> = files
        .iter()
        .filter(|f| ends(f, &[".sln", ".slnx"]))
        .collect();
    let projects: Vec<&String> = files
        .iter()
        .filter(|f| ends(f, &[".csproj", ".fsproj", ".vbproj"]))
        .collect();
    let top: Vec<&&String> = solutions
        .iter()
        .chain(&projects)
        .filter(|f| !f.contains('/'))
        .collect();
    let mut add = |name: &str, command: String, source: &str| {
        found.add(name, Some("dotnet"), command, source.to_owned());
    };
    if let [only] = top.as_slice() {
        add("build", "dotnet build".to_owned(), only);
        add("test", "dotnet test".to_owned(), only);
    } else if let [solution] = solutions.as_slice() {
        add("build", format!("dotnet build {solution}"), solution);
        add("test", format!("dotnet test {solution}"), solution);
    } else {
        let is_test = |f: &&&String| {
            let file = f.rsplit('/').next().unwrap_or(f.as_str());
            file.to_ascii_lowercase().contains("test")
        };
        let (tests, apps): (Vec<&&String>, Vec<&&String>) = projects.iter().partition(is_test);
        if let [app] = apps.as_slice() {
            add("build", format!("dotnet build {app}"), app);
        }
        for project in tests {
            add("test", format!("dotnet test {project}"), project);
        }
    }
}

/// Maven's or Gradle's tests, with the project's wrapper if it has one for this shell.
fn java(dir: &Path, windows: bool, found: &mut Found) {
    let wrapper = |unix: &str, cmd: &str| {
        if windows {
            has(dir, cmd).then(|| cmd.to_owned())
        } else {
            has(dir, unix).then(|| format!("./{unix}"))
        }
    };
    if has(dir, "pom.xml") {
        let (maven, source) = match wrapper("mvnw", "mvnw.cmd") {
            Some(w) => (w, "pom.xml, with the Maven wrapper"),
            None => ("mvn".to_owned(), "pom.xml"),
        };
        found.add(
            "test",
            Some("maven"),
            format!("{maven} -B test"),
            source.to_owned(),
        );
    }
    let Some(build) = ["build.gradle", "build.gradle.kts"]
        .into_iter()
        .find(|f| has(dir, f))
    else {
        return;
    };
    let (gradle, source) = match wrapper("gradlew", "gradlew.bat") {
        Some(w) => (w, format!("{build}, with the Gradle wrapper")),
        None => ("gradle".to_owned(), build.to_owned()),
    };
    found.add("test", Some("gradle"), format!("{gradle} test"), source);
}

/// `cargo fmt --check`, clippy and `cargo test` for a Rust package or workspace (`--locked`
/// if it has a Cargo.lock).
fn rust(dir: &Path, found: &mut Found) {
    if !has(dir, "Cargo.toml") {
        return;
    }
    let locked = if has(dir, "Cargo.lock") {
        " --locked"
    } else {
        ""
    };
    for (name, command) in [
        ("fmt", "cargo fmt --check".to_owned()),
        (
            "clippy",
            format!("cargo clippy --all-targets{locked} -- -D warnings"),
        ),
        ("test", format!("cargo test{locked}")),
    ] {
        found.add(name, Some("cargo"), command, "Cargo.toml".to_owned());
    }
}

/// A Makefile's `test` and `lint` targets.
fn make(dir: &Path, found: &mut Found) {
    let Some((file, text)) = ["GNUmakefile", "Makefile", "makefile"]
        .into_iter()
        .find_map(|f| Some((f, read(dir, f)?)))
    else {
        return;
    };
    let targets = make_targets(&text);
    for target in ["test", "lint"] {
        if targets.iter().any(|t| t == target) {
            found.add(
                target,
                Some("make"),
                format!("make {target}"),
                format!("{file} target \"{target}\""),
            );
        }
    }
}

/// The targets a Makefile's rules name (not its variables or special targets).
fn make_targets(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in text.lines() {
        if line.starts_with(['\t', ' ', '#']) {
            continue;
        }
        let Some((before, after)) = line.split_once(':') else {
            continue;
        };
        if after.starts_with('=') || before.contains('=') {
            continue;
        }
        targets.extend(
            before
                .split_whitespace()
                .filter(|t| !t.starts_with('.') && !t.contains('$') && !t.contains('%'))
                .map(str::to_owned),
        );
    }
    targets
}

/// A job of a CI workflow, as far as checks go.
#[derive(Debug, Default)]
struct Job {
    id: String,
    /// Its steps' default `working-directory`.
    dir: Option<String>,
    steps: Vec<Step>,
}

#[derive(Debug, Default)]
struct Step {
    name: Option<String>,
    run: Option<String>,
    dir: Option<String>,
    shell: Option<String>,
}

/// The steps of each `.github/workflows/*.yml` job that run a command: as the closest match
/// to what CI runs, each after the job's earlier steps that install the project's
/// dependencies there. Steps that use the workflow's expressions or GitHub's variables,
/// that set up the machine, or that publish, deploy or push, aren't proposed.
fn workflows(dir: &Path, found: &mut Found) {
    let folder = dir.join(".github").join("workflows");
    for file in files_in(&folder)
        .into_iter()
        .filter(|f| f.ends_with(".yml") || f.ends_with(".yaml"))
    {
        let Some(text) = read(&folder, &file) else {
            continue;
        };
        for job in parse_workflow(&text) {
            // The commands of the job's steps so far that install its dependencies, and
            // where they ran.
            let mut installs: Vec<(Option<String>, String)> = Vec::new();
            for step in &job.steps {
                let Some(lines) = step
                    .run
                    .as_deref()
                    .and_then(|script| ci_commands(script, step.shell.as_deref()))
                else {
                    continue;
                };
                let at = step.dir.clone().or_else(|| job.dir.clone());
                let checks: Vec<&String> = lines.iter().filter(|l| !installs_deps(l)).collect();
                let Some(first) = checks.first() else {
                    installs.extend(lines.iter().map(|l| (at.clone(), l.clone())));
                    continue;
                };
                let mut parts: Vec<String> = Vec::new();
                if let Some(at) = &at {
                    parts.push(format!("cd {}", quoted(at)));
                }
                if checks.len() == lines.len() {
                    parts.extend(
                        installs
                            .iter()
                            .filter(|(dir, _)| *dir == at)
                            .map(|(_, c)| c.clone()),
                    );
                }
                parts.extend(lines.iter().cloned());
                let (name, label) = match &step.name {
                    Some(name) => (slug(name), name.clone()),
                    None => (
                        slug(&command_words(first)),
                        format!("run: {}", clip_text(first, 50)),
                    ),
                };
                found.add(
                    &format!("ci-{name}"),
                    None,
                    parts.join(" && "),
                    format!(
                        ".github/workflows/{file}, job \"{}\", step \"{label}\"",
                        job.id
                    ),
                );
            }
        }
    }
}

/// `dir` for a `cd` both shells read: in double quotes if it has a space.
fn quoted(dir: &str) -> String {
    if dir.contains(' ') {
        format!("\"{dir}\"")
    } else {
        dir.to_owned()
    }
}

/// `text` cut to `max` characters, with `…` if it was longer.
fn clip_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// `text` as a check name's part: lowercase letters and digits joined by `-`.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if out.len() >= 40 {
            break;
        }
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "step".to_owned()
    } else {
        out.to_owned()
    }
}

/// The words that say what a command runs: `npm run lint` -> `npm lint`, `python -m pytest`
/// -> `pytest`.
fn command_words(command: &str) -> String {
    const FILLER: [&str; 7] = ["run", "exec", "python", "python3", "npx", "uv", "poetry"];
    command
        .split_whitespace()
        .filter(|w| {
            !w.starts_with('-')
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && !FILLER.contains(w)
        })
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Commands that install a project's dependencies from its lockfile or manifest.
const DEPENDENCY_INSTALLS: &[&str] = &[
    "npm ci",
    "npm install",
    "npm i",
    "pnpm install",
    "pnpm i",
    "yarn install",
    "bun install",
    "pip install",
    "pip3 install",
    "python -m pip install",
    "python3 -m pip install",
    "uv sync",
    "poetry install",
    "go mod download",
    "dotnet restore",
    "bundle install",
];

/// Whether `line` installs the project's dependencies (and nothing else).
fn installs_deps(line: &str) -> bool {
    !line.contains(" -g")
        && !line.contains("--global")
        && (line == "yarn" || starts_as(line, DEPENDENCY_INSTALLS))
}

/// Whether `line` is `command`, or starts with it and then a space, for one of `commands`.
fn starts_as(line: &str, commands: &[&str]) -> bool {
    commands.iter().any(|c| {
        line == *c
            || line
                .strip_prefix(c)
                .is_some_and(|rest| rest.starts_with(' '))
    })
}

/// Commands that set up the machine or only report: the worker has its own tools, so CI's
/// are left out.
const MACHINE_SETUP: &[&str] = &[
    "sudo",
    "apt",
    "apt-get",
    "brew",
    "choco",
    "winget",
    "rustup",
    "cargo install",
    "pipx install",
    "go install",
    "corepack",
    "npm install -g",
    "npm i -g",
    "dotnet tool install",
    "nvm",
    "curl",
    "wget",
    "git config",
    "git fetch",
    "echo",
    "printf",
    "cat",
    "ls",
    "pwd",
    "which",
    "sleep",
];

/// Commands that publish, deploy or push: steps that run one are never proposed.
const SHIPPING_COMMANDS: &[&str] = &[
    "gh",
    "aws",
    "az",
    "gcloud",
    "kubectl",
    "helm",
    "terraform",
    "twine",
    "codecov",
    "coveralls",
    "git push",
    "git tag",
    "docker push",
    "docker login",
    "npm version",
    "npx semantic-release",
];
/// Words that, in a command's arguments (not its options), say it ships something.
const SHIPPING_WORDS: &[&str] = &["publish", "deploy", "upload", "push"];

/// Whether command line `line` publishes, deploys or pushes something.
fn ships(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.split(['&', '|', ';'])
        .any(|command| starts_as(command.trim(), SHIPPING_COMMANDS))
        || line
            .split_whitespace()
            .filter(|word| !word.starts_with('-'))
            .flat_map(|word| word.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
            .any(|part| SHIPPING_WORDS.contains(&part))
}

/// The first words of shell lines that open or close a block, which joining lines with
/// `&&` would break.
const SHELL_BLOCKS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "function", "{", "}",
];

/// A CI step's script as the commands of a check, in order: lines continued with `\` are
/// joined, comments, `set -e` lines and machine setup are left out. None if the step isn't
/// one to propose: another shell than bash or sh, the workflow's expressions or GitHub's
/// variables, shell blocks or here-documents, or a command that ships something.
fn ci_commands(script: &str, shell: Option<&str>) -> Option<Vec<String>> {
    if shell.is_some_and(|s| !matches!(s.split_whitespace().next(), Some("bash" | "sh"))) {
        return None;
    }
    if script.contains("${{") || script.contains("GITHUB_") || script.contains("<<") {
        return None;
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for raw in script.lines() {
        let line = raw.trim();
        if line.starts_with('#') || (line.is_empty() && current.is_empty()) {
            continue;
        }
        if let Some(head) = line.strip_suffix('\\') {
            current.push_str(head.trim_end());
            current.push(' ');
            continue;
        }
        current.push_str(line);
        lines.push(std::mem::take(&mut current).trim().to_owned());
    }
    if !current.trim().is_empty() {
        lines.push(current.trim().to_owned());
    }
    lines.retain(|l| !l.is_empty() && !l.starts_with("set -") && !l.starts_with("set +"));
    if lines.iter().any(|l| {
        let first = l.split_whitespace().next().unwrap_or("");
        SHELL_BLOCKS.contains(&first)
            || l.ends_with(" do")
            || l.ends_with(" then")
            || l.ends_with('{')
            || ships(l)
    }) {
        return None;
    }
    lines.retain(|l| !starts_as(l, MACHINE_SETUP));
    (!lines.is_empty()).then_some(lines)
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn blank(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// A YAML scalar without its quotes, or a plain one without its comment.
fn unquote(value: &str) -> String {
    let value = value.trim();
    if let Some(inner) = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .filter(|_| value.len() >= 2)
    {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .filter(|_| value.len() >= 2)
    {
        return inner.replace("''", "'");
    }
    match value.find(" #") {
        Some(at) => value[..at].trim_end().to_owned(),
        None => value.to_owned(),
    }
}

/// The jobs of a GitHub Actions workflow and their steps' names, scripts, working folders
/// and shells: the subset of YAML workflows use for them (block mappings and sequences,
/// plain, quoted and block scalars), read line by line.
fn parse_workflow(text: &str) -> Vec<Job> {
    let lines: Vec<&str> = text.lines().collect();
    let mut jobs: Vec<Job> = Vec::new();
    let Some(start) = lines.iter().position(|l| l.trim_end() == "jobs:") else {
        return jobs;
    };
    let mut job_indent: Option<usize> = None;
    // The indent of the job's `steps:`, of its items' `-`, and of the current item's keys.
    let mut steps_indent: Option<usize> = None;
    let mut item_indent: Option<usize> = None;
    let mut key_indent = 0;
    let mut i = start + 1;
    while i < lines.len() {
        let line = lines[i];
        if blank(line) {
            i += 1;
            continue;
        }
        let at = indent(line);
        let text = line.trim();
        if at == 0 {
            break;
        }
        let job_at = *job_indent.get_or_insert(at);
        if at <= job_at {
            if let Some(id) = unquote(text).strip_suffix(':') {
                jobs.push(Job {
                    id: unquote(id),
                    ..Job::default()
                });
            }
            steps_indent = None;
            item_indent = None;
            i += 1;
            continue;
        }
        let Some(job) = jobs.last_mut() else {
            i += 1;
            continue;
        };
        if let Some(steps_at) = steps_indent {
            let item = text == "-" || text.starts_with("- ");
            if at < steps_at || (at == steps_at && !item) {
                steps_indent = None;
                item_indent = None;
            } else if item && item_indent.is_none_or(|item_at| item_at == at) {
                item_indent = Some(at);
                job.steps.push(Step::default());
                let step = job.steps.last_mut().expect("just pushed");
                let rest = text[1..].trim_start();
                if rest.is_empty() {
                    // `-` alone: the step's keys start on the next line.
                    key_indent = lines[i + 1..]
                        .iter()
                        .find(|l| !blank(l))
                        .map_or(at + 2, |l| indent(l));
                    i += 1;
                } else {
                    key_indent = at + text.len() - rest.len();
                    i = step_key(&lines, i, rest, key_indent, step);
                }
                continue;
            } else {
                match job.steps.last_mut() {
                    Some(step) if at == key_indent => {
                        i = step_key(&lines, i, text, key_indent, step);
                    }
                    _ => i += 1,
                }
                continue;
            }
        }
        if unquote(text) == "steps:" {
            steps_indent = Some(at);
        } else if let Some(dir) = text.strip_prefix("working-directory:") {
            job.dir = Some(unquote(dir));
        }
        i += 1;
    }
    jobs
}

/// Reads the step key on line `i` (`text`, at `key_indent`) into `step`, with a value that
/// goes on over the lines after it; the line after it.
fn step_key(lines: &[&str], i: usize, text: &str, key_indent: usize, step: &mut Step) -> usize {
    let mut next = i + 1;
    let Some((key, value)) = text.split_once(':') else {
        return next;
    };
    let value = value.trim();
    // The lines after it that belong to it: more indented, or blank.
    let mut block: Vec<&str> = Vec::new();
    while let Some(line) = lines.get(next) {
        if !line.trim().is_empty() && indent(line) <= key_indent {
            break;
        }
        block.push(line);
        next += 1;
    }
    let value = if value.starts_with('|') || value.starts_with('>') {
        let strip = block
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| indent(l))
            .min()
            .unwrap_or(0);
        let body: Vec<&str> = block
            .iter()
            .map(|l| l.get(strip..).unwrap_or("").trim_end())
            .collect();
        if value.starts_with('>') {
            fold(&body)
        } else {
            body.join("\n").trim_end().to_owned()
        }
    } else {
        let mut value = value.to_owned();
        for line in block.iter().filter(|l| !blank(l)) {
            value.push(' ');
            value.push_str(line.trim());
        }
        unquote(&value)
    };
    match key.trim() {
        "name" => step.name = Some(value),
        "run" => step.run = Some(value),
        "working-directory" => step.dir = Some(value),
        "shell" => step.shell = Some(value),
        _ => {}
    }
    next
}

/// A folded block scalar's lines: joined with spaces, a blank line making a line break.
fn fold(lines: &[&str]) -> String {
    let mut out = String::new();
    for line in lines {
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push(' ');
        }
        out.push_str(line);
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sample repository with `files` (path, text).
    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    /// The proposals for `files` on a Linux or macOS worker, as (name, command, source).
    fn proposals(files: &[(&str, &str)]) -> Vec<(String, String, String)> {
        let dir = repo(files);
        detect_for(dir.path(), false)
            .into_iter()
            .map(|p| (p.name, p.command, p.source))
            .collect()
    }

    fn p(name: &str, command: &str, source: &str) -> (String, String, String) {
        (name.to_owned(), command.to_owned(), source.to_owned())
    }

    const PACKAGE: &str = r#"{
        "name": "shop",
        "scripts": {
            "dev": "vite",
            "build": "vite build",
            "test": "vitest run",
            "lint": "eslint .",
            "typecheck": "tsc --noEmit",
            "format": "prettier --write ."
        }
    }"#;

    #[test]
    fn a_node_repository_with_pnpm_gets_its_scripts_run_with_pnpm() {
        let install = "pnpm install --frozen-lockfile";
        let why = "(pnpm, from pnpm-lock.yaml)";
        assert_eq!(
            proposals(&[
                ("package.json", PACKAGE),
                ("pnpm-lock.yaml", "lockfileVersion: '9.0'\n"),
            ]),
            vec![
                p(
                    "test",
                    &format!("{install} && pnpm test"),
                    &format!("package.json script \"test\" {why}"),
                ),
                p(
                    "lint",
                    &format!("{install} && pnpm run lint"),
                    &format!("package.json script \"lint\" {why}"),
                ),
                p(
                    "build",
                    &format!("{install} && pnpm run build"),
                    &format!("package.json script \"build\" {why}"),
                ),
                p(
                    "typecheck",
                    &format!("{install} && pnpm run typecheck"),
                    &format!("package.json script \"typecheck\" {why}"),
                ),
            ]
        );
    }

    #[test]
    fn each_lockfile_names_its_package_manager_and_npms_placeholder_test_is_left_out() {
        let tests = |lockfile: &str| {
            let package = r#"{"scripts": {"test": "jest", "lint": "eslint ."}}"#;
            proposals(&[("package.json", package), (lockfile, "")])
                .into_iter()
                .map(|(name, command, _)| format!("{name}={command}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tests("yarn.lock"),
            [
                "test=yarn install --frozen-lockfile && yarn test",
                "lint=yarn install --frozen-lockfile && yarn run lint",
            ]
        );
        assert_eq!(
            tests("bun.lockb"),
            [
                "test=bun install --frozen-lockfile && bun run test",
                "lint=bun install --frozen-lockfile && bun run lint",
            ]
        );
        assert_eq!(
            tests("package-lock.json"),
            [
                "test=npm ci --no-audit --no-fund && npm test",
                "lint=npm ci --no-audit --no-fund && npm run lint",
            ]
        );
        let placeholder = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
        assert_eq!(proposals(&[("package.json", placeholder)]), vec![]);
    }

    #[test]
    fn a_python_repository_with_pyproject_gets_pytest_ruff_and_mypy() {
        let pyproject = "[project]\nname = \"shop\"\n\n[project.optional-dependencies]\n\
                         dev = [\"pytest>=8\", \"pytest-cov\", \"ruff\", \"mypy\"]\n\n\
                         [tool.ruff]\nline-length = 100\n";
        let files = [("pyproject.toml", pyproject)];
        let source = |tool: &str| format!("pyproject.toml names {tool}");
        assert_eq!(
            proposals(&files),
            vec![
                p("test", "python3 -m pytest", &source("pytest")),
                p("lint", "python3 -m ruff check .", &source("ruff")),
                p("typecheck", "python3 -m mypy .", &source("mypy")),
            ]
        );
        // Windows has `python`; a project uv locks runs its tools with uv.
        let dir = repo(&files);
        assert_eq!(detect_for(dir.path(), true)[0].command, "python -m pytest");
        let locked = proposals(&[("pyproject.toml", pyproject), ("uv.lock", "")]);
        assert_eq!(
            locked[0],
            p(
                "test",
                "uv run pytest",
                "pyproject.toml names pytest (uv, from uv.lock)"
            )
        );
    }

    #[test]
    fn tox_or_a_requirements_file_with_pytest_proposes_the_tests() {
        assert_eq!(
            proposals(&[("tox.ini", "[tox]\nenvlist = py312\n")]),
            vec![p("test", "tox", "tox.ini")]
        );
        assert_eq!(
            proposals(&[("requirements-dev.txt", "black\npytest==8.2\n")]),
            vec![p(
                "test",
                "python3 -m pytest",
                "requirements-dev.txt lists pytest"
            )]
        );
        assert_eq!(proposals(&[("requirements.txt", "flask\n")]), vec![]);
    }

    #[test]
    fn a_go_module_gets_go_vet_and_go_test() {
        assert_eq!(
            proposals(&[("go.mod", "module example.com/shop\n\ngo 1.22\n")]),
            vec![
                p("lint", "go vet ./...", "go.mod (go vet)"),
                p("test", "go test ./...", "go.mod (go test)"),
            ]
        );
    }

    #[test]
    fn a_dotnet_solution_gets_dotnet_build_and_dotnet_test() {
        assert_eq!(
            proposals(&[
                ("Shop.sln", "Microsoft Visual Studio Solution File\n"),
                ("src/Shop/Shop.csproj", "<Project />\n"),
                ("tests/Shop.Tests/Shop.Tests.csproj", "<Project />\n"),
            ]),
            vec![
                p("build", "dotnet build", "Shop.sln"),
                p("test", "dotnet test", "Shop.sln"),
            ]
        );
        // Without a solution, the project is built and its test project tested.
        assert_eq!(
            proposals(&[
                ("src/Api/Api.csproj", "<Project />\n"),
                ("tests/Api.Tests/Api.Tests.csproj", "<Project />\n"),
            ]),
            vec![
                p(
                    "build",
                    "dotnet build src/Api/Api.csproj",
                    "src/Api/Api.csproj"
                ),
                p(
                    "test",
                    "dotnet test tests/Api.Tests/Api.Tests.csproj",
                    "tests/Api.Tests/Api.Tests.csproj",
                ),
            ]
        );
    }

    #[test]
    fn java_and_rust_build_files_get_their_usual_checks() {
        assert_eq!(
            proposals(&[("pom.xml", "<project />\n"), ("mvnw", "#!/bin/sh\n")]),
            vec![p(
                "test",
                "./mvnw -B test",
                "pom.xml, with the Maven wrapper"
            )]
        );
        let dir = repo(&[("build.gradle.kts", ""), ("gradlew.bat", "")]);
        assert_eq!(
            detect_for(dir.path(), true),
            vec![Proposal {
                name: "test".into(),
                command: "gradlew.bat test".into(),
                source: "build.gradle.kts, with the Gradle wrapper".into(),
            }]
        );
        assert_eq!(
            proposals(&[("Cargo.toml", "[package]\n"), ("Cargo.lock", "")]),
            vec![
                p("fmt", "cargo fmt --check", "Cargo.toml"),
                p(
                    "clippy",
                    "cargo clippy --all-targets --locked -- -D warnings",
                    "Cargo.toml"
                ),
                p("test", "cargo test --locked", "Cargo.toml"),
            ]
        );
    }

    #[test]
    fn a_makefiles_test_and_lint_targets_become_checks() {
        let makefile = "GO ?= go\nFLAGS := -v\n.PHONY: test lint build\n\n\
                        build:\n\t$(GO) build ./...\n\n\
                        test: build ## run the tests\n\t$(GO) test $(FLAGS) ./...\n\n\
                        lint:\n\tgolangci-lint run\n\n\
                        # check: not a target\n";
        assert_eq!(
            proposals(&[("Makefile", makefile)]),
            vec![
                p("test", "make test", "Makefile target \"test\""),
                p("lint", "make lint", "Makefile target \"lint\""),
            ]
        );
        // Beside package.json's scripts, its targets keep their own names.
        let both = proposals(&[
            ("Makefile", makefile),
            ("package.json", r#"{"scripts": {"test": "jest"}}"#),
        ]);
        let names: Vec<&str> = both.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["test", "make-test", "lint"]);
    }

    const WORKFLOW: &str = r#"name: CI
on: [push, pull_request]

jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with:
          node-version: 22
      - name: Install
        run: npm ci
      - name: Lint
        run: npm run lint
      - name: Unit tests
        working-directory: web
        run: |
          # the web app's own dependencies
          npm ci
          npm test -- --coverage
      - name: Summary
        run: echo "done" >> $GITHUB_STEP_SUMMARY
      - name: Integration
        run: npm run integration -- --shard=${{ matrix.shard }}
      - name: Publish
        if: github.ref == 'refs/heads/main'
        run: npm publish
        env:
          NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}
  e2e:
    runs-on: ubuntu-latest
    defaults:
      run:
        working-directory: app
    steps:
      - uses: actions/checkout@v4
      - run: sudo apt-get install -y chromium
      - run: >
          python -m pytest
          -q tests/e2e
      - name: Windows only
        shell: pwsh
        run: Invoke-Pester
"#;

    #[test]
    fn ci_workflow_run_steps_become_checks_as_ci_runs_them() {
        let source = |job: &str, step: &str| {
            format!(".github/workflows/ci.yml, job \"{job}\", step \"{step}\"")
        };
        assert_eq!(
            proposals(&[(".github/workflows/ci.yml", WORKFLOW)]),
            vec![
                p("ci-lint", "npm ci && npm run lint", &source("test", "Lint")),
                p(
                    "ci-unit-tests",
                    "cd web && npm ci && npm test -- --coverage",
                    &source("test", "Unit tests"),
                ),
                p(
                    "ci-pytest",
                    "cd app && python -m pytest -q tests/e2e",
                    &source("e2e", "run: python -m pytest -q tests/e2e"),
                ),
            ]
        );
        // A step that runs what a build file's check runs isn't proposed twice.
        let go = "jobs:\n  ci:\n    steps:\n      - run: go test ./...\n      - run: go test -race ./...\n";
        let names: Vec<String> =
            proposals(&[("go.mod", "module m\n"), (".github/workflows/go.yaml", go)])
                .into_iter()
                .map(|(name, command, _)| format!("{name}={command}"))
                .collect();
        assert_eq!(
            names,
            [
                "lint=go vet ./...",
                "test=go test ./...",
                "ci-go-test=go test -race ./...",
            ]
        );
    }

    #[test]
    fn proposals_leave_out_what_the_folders_checks_already_run() {
        let dir = repo(&[("go.mod", "module m\n")]);
        let existing = BTreeMap::from([
            ("vet".to_owned(), "go vet ./...".to_owned()),
            ("test".to_owned(), "go test -short ./...".to_owned()),
        ]);
        let fresh = new_to(&existing, detect_for(dir.path(), false));
        assert_eq!(fresh.len(), 1);
        assert_eq!(
            (fresh[0].name.as_str(), fresh[0].command.as_str()),
            ("test-2", "go test ./...")
        );
    }

    fn result(name: &str, passed: bool) -> CheckResult {
        CheckResult {
            name: name.to_owned(),
            command: String::new(),
            exit_code: Some(if passed { 0 } else { 1 }),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1200,
            output: String::new(),
            cost: None,
        }
    }

    #[test]
    fn a_check_that_failed_its_try_is_left_out_unless_the_owner_keeps_it() {
        let accepted = BTreeMap::from([
            ("lint".to_owned(), "npm run lint".to_owned()),
            ("test".to_owned(), "npm test".to_owned()),
            ("build".to_owned(), "npm run build".to_owned()),
        ]);
        let results = [result("lint", true), result("test", false)];
        let (kept, left_out) = kept_after_try(&accepted, &results, &[]);
        assert_eq!(
            kept.keys().collect::<Vec<_>>(),
            ["build", "lint"],
            "build wasn't tried, lint passed"
        );
        assert_eq!(left_out, ["test"]);
        let (kept, left_out) = kept_after_try(&accepted, &results, &["test".to_owned()]);
        assert_eq!(kept.len(), 3);
        assert!(left_out.is_empty());
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// Try checks runs each check once on the commit the folder is on, in a clean checkout:
    /// a change the folder has uncommitted isn't there, and a failing check says how.
    #[tokio::test]
    async fn try_checks_runs_each_check_once_on_a_clean_checkout_of_the_folders_commit() {
        let folder = repo(&[("README.md", "shop\n")]);
        let dir = folder.path();
        git(dir, &["init", "-q", "-b", "main"]);
        // Whatever line endings the machine's own Git config asks for (core.safecrlf refuses
        // this LF file where core.autocrlf is set).
        git(dir, &["config", "core.autocrlf", "false"]);
        git(dir, &["add", "."]);
        git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "first",
            ],
        );
        std::fs::write(dir.join("README.md"), "changed, not committed\n").unwrap();
        let worktrees = tempfile::tempdir().unwrap();
        let checks = BTreeMap::from([
            ("clean".to_owned(), "git diff --quiet".to_owned()),
            ("fails".to_owned(), "exit 3".to_owned()),
        ]);
        let tried = try_checks(dir, worktrees.path(), &checks, Duration::from_secs(60))
            .await
            .unwrap();
        assert!(tried.on.starts_with("main at "), "{}", tried.on);
        let outcome: Vec<(&str, bool, Option<i32>)> = tried
            .results
            .iter()
            .map(|r| (r.name.as_str(), r.passed, r.exit_code))
            .collect();
        assert_eq!(
            outcome,
            [("clean", true, Some(0)), ("fails", false, Some(3))]
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("README.md")).unwrap(),
            "changed, not committed\n"
        );
        assert!(
            try_checks(
                dir,
                worktrees.path(),
                &BTreeMap::new(),
                Duration::from_secs(60)
            )
            .await
            .is_err()
        );
    }
}
