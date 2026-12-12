//! Add CI (issue #1153): a linked repository without a GitHub Actions workflow is offered a
//! pull request that adds one, [`WORKFLOW`]. It runs the folder's checks, a job each, on pull
//! requests and on pushes to the default branch (and to the boss's merge-queue batches), on
//! the OS and with the toolchains of the folder's stack. Once it has merged, the boss's merge
//! gate (CI on a pull request's head) applies as in any repository with CI. Nothing is pushed
//! and no pull request opens before the owner confirms.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::github::{Repo, RepoStore, WORKFLOWS_DIR};
use crate::profile::Profile;
use crate::worktree::Worktree;

/// The workflow Add CI adds.
pub const WORKFLOW: &str = ".github/workflows/proofkin-checks.yml";
/// The branch its pull request comes from.
pub const BRANCH: &str = "proofkin/add-ci";
/// Its pull request's title and commit message.
const TITLE: &str = "Add CI: run the folder's checks on pull requests";
/// The branches the boss's merge queue tests batches on: the workflow runs there too.
const BATCH_BRANCHES: &str = "proofkin/queue/**";

/// What Add CI offers a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    /// Where the workflow goes in the repository ([`WORKFLOW`]).
    pub path: String,
    /// The workflow file.
    pub workflow: String,
    /// The GitHub runner its jobs run on: `ubuntu-latest`, or `windows-latest` when a check
    /// runs something only Windows has.
    pub runs_on: String,
    /// The toolchains it sets up, in words.
    pub toolchains: Vec<String>,
    /// The checks it runs, a job each: name and command.
    pub checks: BTreeMap<String, String>,
}

impl Offer {
    /// What the owner confirms before the pull request for folder `name` opens.
    pub fn summary(&self, name: &str) -> String {
        let toolchains = if self.toolchains.is_empty() {
            String::new()
        } else {
            format!(", setting up {}", self.toolchains.join(", "))
        };
        format!(
            "'{name}' has no CI workflow. Add CI opens a pull request that adds {}: it runs the \
             checks {} on pull requests and on pushes to the default branch, a job each, on \
             {}{toolchains}. Once it has merged, the boss merges a pull request there once CI \
             has run on its head.",
            self.path,
            self.names(),
            self.runs_on,
        )
    }

    /// The names of its checks, for a sentence.
    fn names(&self) -> String {
        self.checks.keys().cloned().collect::<Vec<_>>().join(", ")
    }

    /// The pull request's description.
    fn description(&self) -> String {
        let mut text = format!(
            "This adds `{}`, which runs this repository's Proofkin checks on pull requests and \
             on pushes to the default branch, a job each, on `{}`:\n\n",
            self.path, self.runs_on,
        );
        for (name, command) in &self.checks {
            let command = crate::runs::one_line(command).replace('`', "'");
            text += &format!("- `{}`: `{command}`\n", name.replace('`', "'"));
        }
        if !self.toolchains.is_empty() {
            text += &format!("\nIt sets up {}.\n", self.toolchains.join(", "));
        }
        text += "\nOnce it has merged, the Proofkin boss merges a plan's pull request here once \
                 CI has run on its head, as in any repository with CI.\n";
        text
    }
}

/// Whether the folder at `dir` has GitHub Actions workflows (`.github/workflows/*.yml` or
/// `*.yaml`).
pub fn has_workflows(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir.join(WORKFLOWS_DIR)) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let file = entry.file_type().is_ok_and(|kind| kind.is_file());
        file && (name.ends_with(".yml") || name.ends_with(".yaml"))
    })
}

/// The checks Add CI's workflow runs for the folder at `dir`: its own `checks`, else those
/// its files propose (see [`crate::check_detect`]). Built-in checks run in Proofkin, not in
/// CI, and are left out.
pub fn checks_for(dir: &Path, checks: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let own: BTreeMap<String, String> = checks
        .iter()
        .filter(|(name, command)| !crate::spec::is_built_in(name) && !command.trim().is_empty())
        .map(|(name, command)| (name.clone(), command.clone()))
        .collect();
    if !own.is_empty() {
        return own;
    }
    crate::check_detect::detect_for(dir, false)
        .into_iter()
        .map(|p| (p.name, p.command))
        .collect()
}

/// Add CI's offer for the folder at `folder`, whose default branch is `branch`, running its
/// `checks`: `None` when it has a workflow already. An error when it has no check to run.
pub fn offer(
    folder: &Path,
    branch: &str,
    checks: &BTreeMap<String, String>,
) -> Result<Option<Offer>> {
    if has_workflows(folder) {
        return Ok(None);
    }
    let checks = checks_for(folder, checks);
    if checks.is_empty() {
        bail!(
            "the folder has no checks for CI to run: add some first (proofkin share checks \
             <folder> --detect)"
        );
    }
    let windows = checks.values().any(|command| windows_only(command));
    let runs_on = if windows {
        "windows-latest"
    } else {
        "ubuntu-latest"
    };
    let setups = setups(folder, &checks);
    Ok(Some(Offer {
        path: WORKFLOW.to_owned(),
        workflow: workflow(branch, runs_on, windows, &setups, &checks),
        runs_on: runs_on.to_owned(),
        toolchains: setups.into_iter().map(|setup| setup.words).collect(),
        checks,
    }))
}

/// The words of `command`, split where a shell splits commands too.
fn words(command: &str) -> impl Iterator<Item = &str> {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, '&' | '|' | ';' | '(' | ')'))
        .map(|word| word.trim_matches(|c| c == '"' || c == '\''))
        .filter(|word| !word.is_empty())
}

/// Whether `command` runs something only a Windows runner has.
fn windows_only(command: &str) -> bool {
    words(command).any(|word| {
        let word = word.to_ascii_lowercase();
        [".cmd", ".bat", ".ps1"]
            .iter()
            .any(|ext| word.ends_with(ext))
            || ["findstr", "powershell", "cmd", "robocopy", "xcopy"].contains(&word.as_str())
    })
}

/// A toolchain the workflow sets up: in words, and its steps (each a list item's lines).
struct Setup {
    words: String,
    steps: Vec<String>,
}

impl Setup {
    fn new(words: &str, step: String) -> Self {
        Self {
            words: words.to_owned(),
            steps: vec![step],
        }
    }

    /// Adds `step`, said as `words` after the toolchain's.
    fn with(&mut self, words: &str, step: String) {
        self.words += words;
        self.steps.push(step);
    }
}

/// The step that runs action `action` with input `with` (`key: value`).
fn uses(action: &str, with: &str) -> String {
    format!("- uses: {action}\n  with:\n    {with}")
}

/// The toolchains of the folder's stack, as the files at its root say, with what its
/// `checks` need.
fn setups(dir: &Path, checks: &BTreeMap<String, String>) -> Vec<Setup> {
    let has = |file: &str| dir.join(file).is_file();
    let runs = |tool: &str| {
        checks
            .values()
            .any(|command| words(command).any(|w| w == tool))
    };
    let mut found = Vec::new();
    if has("package.json") {
        if has("bun.lock") || has("bun.lockb") || runs("bun") {
            found.push(Setup::new("Bun", "- uses: oven-sh/setup-bun@v2".to_owned()));
        } else {
            let version = if has(".nvmrc") {
                "node-version-file: .nvmrc"
            } else if has(".node-version") {
                "node-version-file: .node-version"
            } else {
                "node-version: lts/*"
            };
            let mut node = Setup::new("Node.js", uses("actions/setup-node@v4", version));
            if has("pnpm-lock.yaml") || has("yarn.lock") || runs("pnpm") || runs("yarn") {
                node.with(" with corepack", "- run: corepack enable".to_owned());
            }
            found.push(node);
        }
    }
    if let Some(python) = python(dir, checks) {
        found.push(python);
    }
    if has("go.mod") {
        let go = uses("actions/setup-go@v5", "go-version-file: go.mod");
        found.push(Setup::new("Go", go));
    }
    if dotnet(dir, 3) {
        let version = if has("global.json") {
            "global-json-file: global.json"
        } else {
            "dotnet-version: 8.0.x"
        };
        let dotnet = uses("actions/setup-dotnet@v4", version);
        found.push(Setup::new(".NET", dotnet));
    }
    let gradle = has("build.gradle") || has("build.gradle.kts");
    if has("pom.xml") || gradle {
        let temurin = "distribution: temurin\n    java-version: \"21\"";
        let mut java = Setup::new("Java 21", uses("actions/setup-java@v4", temurin));
        if gradle && !has("gradlew") {
            let step = "- uses: gradle/actions/setup-gradle@v4".to_owned();
            java.with(" with Gradle", step);
        }
        found.push(java);
    }
    if has("Cargo.toml") {
        let rust = uses(
            "dtolnay/rust-toolchain@stable",
            "components: clippy, rustfmt",
        );
        found.push(Setup::new("Rust (stable, with clippy and rustfmt)", rust));
    }
    found
}

/// Python, for a folder with Python's files at its root, with the tools its `checks` use.
fn python(dir: &Path, checks: &BTreeMap<String, String>) -> Option<Setup> {
    let has = |file: &str| dir.join(file).is_file();
    let mut requirements: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|file| file.starts_with("requirements") && file.ends_with(".txt"))
        .collect();
    requirements.sort();
    let files = ["pyproject.toml", "setup.py", "tox.ini", "pytest.ini"];
    if !files.iter().any(|file| has(file)) && requirements.is_empty() {
        return None;
    }
    let version = if has(".python-version") {
        "python-version-file: .python-version"
    } else {
        "python-version: \"3.x\""
    };
    let mut python = Setup::new("Python", uses("actions/setup-python@v5", version));
    let runs = |tool: &str| {
        checks
            .values()
            .any(|command| words(command).any(|w| w == tool))
    };
    if has("uv.lock") || runs("uv") {
        python.with(" with uv", "- uses: astral-sh/setup-uv@v5".to_owned());
    } else if has("poetry.lock") || runs("poetry") {
        let poetry = "- run: pipx install poetry && poetry install".to_owned();
        python.with(" with Poetry", poetry);
    } else {
        let mut installs: Vec<String> = requirements.iter().map(|f| format!("-r {f}")).collect();
        for tool in ["pytest", "ruff", "mypy", "tox"] {
            if runs(tool) {
                installs.push(tool.to_owned());
            }
        }
        if !installs.is_empty() {
            let install = format!("- run: python -m pip install {}", installs.join(" "));
            python.with(" with what its checks need", install);
        }
    }
    Some(python)
}

/// Whether the folder at `dir` has a .NET solution or project in its top `depth` levels.
fn dotnet(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let projects = [".sln", ".slnx", ".csproj", ".fsproj", ".vbproj"];
        if kind.is_file() && projects.iter().any(|ext| name.ends_with(ext)) {
            return true;
        }
        let skipped = ["node_modules", "target", "bin", "obj"].contains(&name.as_str());
        if kind.is_dir() && !name.starts_with('.') && !skipped {
            folders.push(entry.path());
        }
    }
    depth > 1 && folders.iter().any(|folder| dotnet(folder, depth - 1))
}

/// `text` as a YAML string.
fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// The workflow: a job per check on `runs_on` (in `cmd` on `windows`), each checking out the
/// repository, setting up `setups` and running the check. Pushes to `branch` and to the
/// merge queue's batches run it, and so do pull requests.
fn workflow(
    branch: &str,
    runs_on: &str,
    windows: bool,
    setups: &[Setup],
    checks: &BTreeMap<String, String>,
) -> String {
    let mut yaml = String::from("# Added by Proofkin: runs the folder's checks, a job each.\n");
    yaml += "name: Proofkin checks\n\non:\n  push:\n";
    yaml += &format!(
        "    branches: [{}, {}]\n",
        quoted(branch),
        quoted(BATCH_BRANCHES),
    );
    yaml += "  pull_request:\n\npermissions:\n  contents: read\n";
    if windows {
        yaml += "\ndefaults:\n  run:\n    shell: cmd\n";
    }
    yaml += "\njobs:\n";
    let mut ids: Vec<String> = Vec::new();
    for (name, command) in checks {
        let id = job_id(name, &ids);
        yaml += &format!("  {id}:\n    name: {}\n", quoted(name));
        yaml += &format!("    runs-on: {runs_on}\n    steps:\n");
        yaml += "      - uses: actions/checkout@v4\n";
        for line in setups.iter().flat_map(|s| &s.steps).flat_map(|s| s.lines()) {
            yaml += &format!("      {line}\n");
        }
        yaml += &format!("      - name: {}\n        run: |\n", quoted(name));
        for line in command.trim().lines().map(str::trim_end) {
            if line.trim().is_empty() {
                yaml += "\n";
            } else {
                yaml += &format!("          {line}\n");
            }
        }
        ids.push(id);
    }
    yaml
}

/// A job id for check `name`, unlike those `taken`: letters, digits, `-` and `_`, starting
/// with a letter or `_`.
fn job_id(name: &str, taken: &[String]) -> String {
    let mut id: String = name
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => c.to_ascii_lowercase(),
            _ => '-',
        })
        .collect();
    if !id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        id = format!("check-{id}");
    }
    let base = id.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The starter Azure Pipelines pipeline Connect a repository adds on Azure Repos (#1894).
pub const AZURE_PIPELINE: &str = ".azure-pipelines/proofkin-checks.yml";

/// The starter Azure Pipelines pipeline for a folder on Azure Repos (see [`azure_pipeline`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AzurePipeline {
    /// Where it goes in the repository ([`AZURE_PIPELINE`]).
    pub path: String,
    pub yaml: String,
    /// The Microsoft-hosted agent image its jobs run on: `ubuntu-latest`, or `windows-latest`
    /// when a check runs something only Windows has.
    pub vm_image: String,
    /// The checks it runs, a job each: name and command.
    pub checks: BTreeMap<String, String>,
}

/// The starter Azure Pipelines pipeline for the folder at `folder`, whose default branch is
/// `branch`, running its `checks` (see [`checks_for`]) a job each, on a Microsoft-hosted agent,
/// whose image has the usual toolchains. Pushes to `branch` run it; a pull request runs it as
/// its branch's build validation, as Azure Repos ignores a YAML pipeline's `pr` trigger. An
/// error when it has no check to run.
pub fn azure_pipeline(
    folder: &Path,
    branch: &str,
    checks: &BTreeMap<String, String>,
) -> Result<AzurePipeline> {
    let checks = checks_for(folder, checks);
    if checks.is_empty() {
        bail!(
            "the folder has no checks for a pipeline to run: add some first (proofkin share \
             checks <folder> --detect)"
        );
    }
    let windows = checks.values().any(|command| windows_only(command));
    let vm_image = if windows {
        "windows-latest"
    } else {
        "ubuntu-latest"
    };
    let mut yaml = String::from(
        "# Added by Proofkin: a starter pipeline that runs the folder's checks, a job each.\n",
    );
    yaml += "# The branch's build validation runs it on each pull request.\n";
    yaml += &format!(
        "trigger:\n  branches:\n    include:\n      - {}\n",
        quoted(branch)
    );
    yaml += &format!("\npool:\n  vmImage: {vm_image}\n\njobs:\n");
    let mut ids: Vec<String> = Vec::new();
    for (name, command) in &checks {
        let id = azure_job_id(name, &ids);
        yaml += &format!("  - job: {id}\n    displayName: {}\n", quoted(name));
        yaml += "    steps:\n      - checkout: self\n";
        yaml += "      - script: |\n";
        for line in command.trim().lines().map(str::trim_end) {
            if line.trim().is_empty() {
                yaml += "\n";
            } else {
                yaml += &format!("          {line}\n");
            }
        }
        yaml += &format!("        displayName: {}\n", quoted(name));
        ids.push(id);
    }
    Ok(AzurePipeline {
        path: AZURE_PIPELINE.to_owned(),
        yaml,
        vm_image: vm_image.to_owned(),
        checks,
    })
}

/// An Azure Pipelines job name for check `name`, unlike those `taken`: letters, digits and
/// `_`, not starting with a digit.
fn azure_job_id(name: &str, taken: &[String]) -> String {
    let mut id: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if !id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        id = format!("check_{id}");
    }
    let base = id.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// Linked repository `name` of `profile`, and its folder's checks.
fn linked(profile: &Profile, name: &str) -> Result<(Repo, BTreeMap<String, String>)> {
    let repo = RepoStore::load(&profile.repos_path())?.get(name)?.clone();
    let checks = profile
        .shares()?
        .get(name)
        .map(|share| share.checks.clone())
        .unwrap_or_default();
    Ok((repo, checks))
}

/// Add CI's offer for linked repository `name` of `profile`, as its clone has it: `None`
/// when it has a workflow.
pub fn offer_for(profile: &Profile, name: &str) -> Result<Option<Offer>> {
    let (repo, checks) = linked(profile, name)?;
    offer(&repo.path, &repo.branch, &checks)
}

/// Opens the pull request that adds [`WORKFLOW`] to linked repository `name`'s default
/// branch, as GitHub has it now, from branch [`BRANCH`], with the profile's GitHub account:
/// the offer it opened and the pull request's URL. Pushing a workflow needs the account's
/// `workflow` scope.
pub async fn open_pull_request(profile: &Profile, name: &str) -> Result<(Offer, String)> {
    open_pull_request_as(profile, name, &profile.github()?).await
}

/// [`open_pull_request`] with the account `creds` (such as the account a connected
/// repository uses, see [`crate::repo_account`]) instead of the profile's.
pub async fn open_pull_request_as(
    profile: &Profile,
    name: &str,
    creds: &crate::github::GithubCredentials,
) -> Result<(Offer, String)> {
    let (repo, checks) = linked(profile, name)?;
    let base = creds.fetched_branch_head(&repo).await?;
    let root = profile.worktrees_dir().join(name);
    let checkout = Worktree::for_check(&repo.path, &root, &base)
        .await
        .context("checking out the default branch")?;
    let Some(offer) = offer(&checkout.path, &repo.branch, &checks)? else {
        bail!(
            "'{name}' has a CI workflow on its {} already ({WORKFLOWS_DIR})",
            repo.branch
        );
    };
    let file = checkout.path.join(WORKFLOW);
    std::fs::create_dir_all(file.parent().context("the workflow is in a folder")?)?;
    std::fs::write(&file, &offer.workflow)?;
    let (commit, _) = checkout.commit(TITLE).await?;
    let commit = commit
        .commit
        .context("adding the workflow changed nothing")?;
    creds
        .push_new_branch(&repo, &commit, BRANCH)
        .await
        .with_context(|| {
            format!(
                "pushing {BRANCH}: if it exists, a pull request adding CI may be open already; \
                 pushing a workflow also needs the GitHub account's workflow scope"
            )
        })?;
    let url = creds
        .create_pr(&repo, BRANCH, TITLE, &offer.description())
        .await?;
    Ok((offer, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    fn commands(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter()
            .map(|(name, command)| ((*name).to_owned(), (*command).to_owned()))
            .collect()
    }

    /// The lines of job `id` of `workflow`, after its id.
    fn job(workflow: &str, id: &str) -> Vec<String> {
        let start = format!("  {id}:");
        workflow
            .lines()
            .skip_while(|line| *line != start)
            .skip(1)
            .take_while(|line| line.starts_with("    "))
            .map(str::to_owned)
            .collect()
    }

    /// Job `id`'s lines, as a workflow running `command` after `setup` has them.
    fn expected(id: &str, setup: &[&str], command: &str) -> Vec<String> {
        let mut lines = vec![
            format!("    name: \"{id}\""),
            "    runs-on: ubuntu-latest".to_owned(),
            "    steps:".to_owned(),
            "      - uses: actions/checkout@v4".to_owned(),
        ];
        lines.extend(setup.iter().map(|line| format!("      {line}")));
        lines.push(format!("      - name: \"{id}\""));
        lines.push("        run: |".to_owned());
        lines.push(format!("          {command}"));
        lines
    }

    #[test]
    fn a_node_folder_without_workflows_gets_a_workflow_running_its_checks() {
        let dir = folder(&[
            (
                "package.json",
                r#"{"scripts":{"test":"vitest","lint":"eslint ."}}"#,
            ),
            ("pnpm-lock.yaml", ""),
            (".nvmrc", "22\n"),
        ]);
        let checks = commands(&[
            ("test", "pnpm install --frozen-lockfile && pnpm test"),
            ("lint", "pnpm install --frozen-lockfile && pnpm run lint"),
            ("spec:spec", ""),
        ]);
        let offered = offer(dir.path(), "main", &checks).unwrap().unwrap();
        assert_eq!(offered.path, ".github/workflows/proofkin-checks.yml");
        assert_eq!(offered.runs_on, "ubuntu-latest");
        assert_eq!(offered.toolchains, ["Node.js with corepack"]);
        // A built-in check runs in Proofkin, not in CI.
        assert_eq!(offered.checks.keys().collect::<Vec<_>>(), ["lint", "test"]);
        let yaml = &offered.workflow;
        let triggers = "on:\n  push:\n    branches: [\"main\", \"proofkin/queue/**\"]\n  \
                        pull_request:\n";
        assert!(yaml.contains(triggers), "{yaml}");
        assert!(yaml.contains("permissions:\n  contents: read\n"), "{yaml}");
        assert!(!yaml.contains("spec"), "{yaml}");
        let node = [
            "- uses: actions/setup-node@v4",
            "  with:",
            "    node-version-file: .nvmrc",
            "- run: corepack enable",
        ];
        for (id, command) in &offered.checks {
            assert_eq!(job(yaml, id), expected(id, &node, command), "{yaml}");
        }
        let summary = offered.summary("web");
        assert!(summary.contains("runs the checks lint, test on pull requests"));
        assert!(offered.description().contains("- `test`: `pnpm install"));
    }

    #[test]
    fn a_rust_folder_without_workflows_gets_a_workflow_running_its_checks() {
        let dir = folder(&[("Cargo.toml", "[package]\nname = \"app\"\n")]);
        let checks = commands(&[
            ("fmt", "cargo fmt --check"),
            (
                "clippy",
                "cargo clippy --all-targets --locked -- -D warnings",
            ),
            ("test", "cargo test --locked"),
        ]);
        let offered = offer(dir.path(), "trunk", &checks).unwrap().unwrap();
        assert_eq!(offered.runs_on, "ubuntu-latest");
        assert_eq!(
            offered.toolchains,
            ["Rust (stable, with clippy and rustfmt)"]
        );
        assert_eq!(offered.checks, checks);
        let yaml = &offered.workflow;
        assert!(
            yaml.contains("branches: [\"trunk\", \"proofkin/queue/**\"]"),
            "{yaml}"
        );
        assert!(!yaml.contains("defaults:"), "{yaml}");
        let rust = [
            "- uses: dtolnay/rust-toolchain@stable",
            "  with:",
            "    components: clippy, rustfmt",
        ];
        for (id, command) in &checks {
            assert_eq!(job(yaml, id), expected(id, &rust, command), "{yaml}");
        }
        // A check only Windows runs puts the jobs on a Windows runner, in cmd.
        let windows = commands(&[("test", "cargo test && findstr /c:ok out.txt")]);
        let offered = offer(dir.path(), "main", &windows).unwrap().unwrap();
        assert_eq!(offered.runs_on, "windows-latest");
        let yaml = &offered.workflow;
        assert!(
            yaml.contains("defaults:\n  run:\n    shell: cmd\n"),
            "{yaml}"
        );
        assert!(yaml.contains("    runs-on: windows-latest\n"), "{yaml}");
    }

    #[test]
    fn a_folder_with_a_workflow_gets_no_add_ci_offer() {
        let dir = folder(&[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            (".github/workflows/build.yaml", "on: push\n"),
        ]);
        assert!(has_workflows(dir.path()));
        let checks = commands(&[("test", "cargo test")]);
        assert_eq!(offer(dir.path(), "main", &checks).unwrap(), None);
        // A folder without checks gets those its files propose; one without any, no offer.
        let bare = folder(&[("Cargo.toml", "[package]\nname = \"app\"\n")]);
        assert!(!has_workflows(bare.path()));
        let proposed = offer(bare.path(), "main", &BTreeMap::new())
            .unwrap()
            .unwrap();
        assert!(
            proposed.checks.contains_key("test"),
            "{:?}",
            proposed.checks
        );
        let empty = folder(&[("README.md", "hi\n")]);
        let refused = offer(empty.path(), "main", &BTreeMap::new()).unwrap_err();
        assert!(refused.to_string().contains("no checks for CI to run"));
    }
}
