//! The tools besides Rust's that a shared folder's checks need on this machine (issue #1154):
//! Node and its package managers, Python with pytest or uv, Go, the .NET SDK, Java with Maven
//! or Gradle, and make with what its targets run. From each check's command it finds the
//! tools (each command's first word and the wrappers it knows), reads the versions the
//! repository asks for (`engines` in package.json, `.nvmrc`, `requires-python`,
//! `.python-version`, go.mod's `go` line and global.json; Cargo's `rust-version` is
//! [`crate::setup`]'s Rust check, issue #989) and asks each tool on PATH for its version.
//! `proofkin doctor --profile` reports them to the folder's owner with each fix, a serving
//! agent tells its peers (see [`share_tools`]), and the boss sends steps where their checks
//! can pass. It only asks: what it runs downloads, installs and changes nothing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::protocol::ShareTool;
use crate::shares::Share;
use crate::toolsets::{Said, Toolsets};
use crate::work_drive::MissingDrive;

/// A tool a check needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tool {
    Node,
    Npm,
    Pnpm,
    Yarn,
    Python,
    Pytest,
    Uv,
    Go,
    Dotnet,
    Java,
    Maven,
    Gradle,
    Make,
    /// No check's [`Needs`] name it (it is [`crate::setup`]'s): only what a folder asks for.
    Rust,
}

impl Tool {
    /// What the report calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Node => "Node",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "Yarn",
            Self::Python => "Python",
            Self::Pytest => "pytest",
            Self::Uv => "uv",
            Self::Go => "Go",
            Self::Dotnet => ".NET SDK",
            Self::Java => "Java",
            Self::Maven => "Maven",
            Self::Gradle => "Gradle",
            Self::Make => "make",
            Self::Rust => "Rust",
        }
    }

    /// Its program on PATH.
    pub(crate) fn program(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Python => "python",
            Self::Pytest => "pytest",
            Self::Uv => "uv",
            Self::Go => "go",
            Self::Dotnet => "dotnet",
            Self::Java => "java",
            Self::Maven => "mvn",
            Self::Gradle => "gradle",
            Self::Make => "make",
            Self::Rust => "rustc",
        }
    }

    /// What it is asked to say its version (.NET: its SDKs).
    fn version_args(self) -> &'static [&'static str] {
        match self {
            Self::Go => &["version"],
            Self::Dotnet => &["--list-sdks"],
            Self::Java => &["-version"],
            _ => &["--version"],
        }
    }

    /// How to get it when it is missing; `version`: the one the repository asks for.
    fn install(self, version: Option<&str>) -> String {
        let v = version.map(|v| format!(" {v}")).unwrap_or_default();
        let pm = self.program();
        match self {
            Self::Node => format!(
                "install Node.js{v} (nvm install {}, or https://nodejs.org)",
                version.unwrap_or("--lts"),
            ),
            Self::Npm => "install Node.js, which comes with npm (https://nodejs.org)".into(),
            Self::Pnpm | Self::Yarn => {
                format!("corepack enable {pm} (it comes with Node.js), or npm install -g {pm}")
            }
            Self::Python => format!("install Python{v} (https://www.python.org/downloads/)"),
            Self::Pytest => "pip install pytest (in the folder's virtual environment)".into(),
            Self::Uv => "install uv (https://docs.astral.sh/uv/)".into(),
            Self::Go => format!("install Go{v} (https://go.dev/dl/)"),
            Self::Dotnet => {
                format!("install the .NET SDK{v} (https://dotnet.microsoft.com/download)")
            }
            Self::Java => "install a JDK (https://adoptium.net) and put its bin on PATH".into(),
            Self::Maven => "install Maven (https://maven.apache.org), or commit mvnw".into(),
            Self::Gradle => "install Gradle (https://gradle.org), or commit gradlew".into(),
            Self::Make => "install GNU make (https://www.gnu.org/software/make/)".into(),
            Self::Rust => format!("install Rust{v} with rustup (https://rustup.rs)"),
        }
    }

    /// How to get `version` (`exact`), or it or later, when the one there doesn't do.
    fn upgrade(self, version: &str, exact: bool) -> String {
        let later = if exact { "" } else { " or later" };
        match self {
            Self::Node => {
                format!(
                    "install Node {version}{later} (nvm install {version}, or https://nodejs.org)"
                )
            }
            Self::Npm | Self::Pnpm | Self::Yarn => {
                format!("npm install -g {}@{version}", self.program())
            }
            Self::Python => format!(
                "install Python {version}{later} (https://www.python.org/downloads/, \
                 pyenv install {version} or uv python install {version})"
            ),
            Self::Go => format!("install Go {version}{later} (https://go.dev/dl/)"),
            other => other.install(Some(version)),
        }
    }
}

/// What a folder's checks need of the tools besides Rust's.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Needs {
    /// Each tool, with the names of the checks that need it.
    pub tools: BTreeMap<Tool, BTreeSet<String>>,
    /// How a check runs Python (`python3`), when one names it.
    pub python: Option<String>,
}

impl Needs {
    fn add(&mut self, tool: Tool, check: &str) {
        self.tools.entry(tool).or_default().insert(check.to_owned());
    }
}

/// Programs that run the command after them: their options and the environment assignments
/// after them are skipped (`env CI=1 npm test`, `bash -c "pnpm lint"`).
const WRAPPERS: &[&str] = &[
    "bash",
    "cmd",
    "command",
    "env",
    "exec",
    "nice",
    "nohup",
    "powershell",
    "pwsh",
    "sh",
    "sudo",
    "time",
    "xvfb-run",
    "zsh",
];

/// The tools a program a check runs needs (`npm`: Node and npm).
fn program_tools(name: &str) -> &'static [Tool] {
    use Tool::*;
    match name {
        "node" => &[Node],
        "npm" | "npx" => &[Node, Npm],
        "pnpm" | "pnpx" => &[Node, Pnpm],
        "yarn" => &[Node, Yarn],
        "pip" | "pip3" => &[Python],
        "pytest" => &[Python, Pytest],
        "uv" | "uvx" => &[Python, Uv],
        "go" | "gofmt" => &[Go],
        "dotnet" => &[Dotnet],
        "java" | "javac" | "mvnw" | "gradlew" => &[Java],
        "mvn" => &[Java, Maven],
        "gradle" => &[Java, Gradle],
        "make" | "gmake" => &[Make],
        name if is_python(name) => &[Python],
        _ => &[],
    }
}

/// `python`, `python3`, `python3.12` or `py`.
fn is_python(name: &str) -> bool {
    name == "py"
        || name
            .strip_prefix("python")
            .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// A command word as a program's name: `./mvnw` is `mvnw`, `C:\node\npm.cmd` is `npm`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .map(str::to_owned)
        .unwrap_or(name)
}

/// `NAME=value`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// What the checks (name → command) of the repository in `folder` need: each command's first
/// words (`npm ci && npm test` runs npm twice), with the tools a wrapper needs and, for make,
/// what its targets run. Rust's tools are [`crate::setup`]'s.
pub fn check_needs(folder: &Path, checks: &BTreeMap<String, String>) -> Needs {
    let mut needs = Needs::default();
    for (name, command) in checks {
        command_needs(folder, command, name, &mut needs, &mut BTreeSet::new());
    }
    needs
}

/// Adds what `command` (part of the check `check`) needs, run in `dir`; `seen`: the make
/// targets already read, so a Makefile that loops is read once.
fn command_needs(
    dir: &Path,
    command: &str,
    check: &str,
    needs: &mut Needs,
    seen: &mut BTreeSet<String>,
) {
    for segment in command.split(['&', '|', ';', '\n']) {
        let words: Vec<&str> = segment
            .split_whitespace()
            .map(|w| w.trim_matches(['"', '\'', '(', ')', '`']))
            .filter(|w| !w.is_empty())
            .collect();
        let (mut first, mut wrapped) = (0, false);
        while let Some(word) = words.get(first) {
            let wrapper = WRAPPERS.contains(&program_name(word).as_str());
            let option = wrapped && (word.starts_with('-') || word.eq_ignore_ascii_case("/c"));
            if !(wrapper || option || is_assignment(word)) {
                break;
            }
            wrapped |= wrapper;
            first += 1;
        }
        let Some(word) = words.get(first) else {
            continue;
        };
        let name = program_name(word);
        for tool in program_tools(&name) {
            needs.add(*tool, check);
        }
        if is_python(&name) && needs.python.is_none() {
            needs.python = Some(name.clone());
        }
        if matches!(name.as_str(), "make" | "gmake") {
            make_needs(dir, &words[first + 1..], check, needs, seen);
        }
    }
}

/// Adds what the targets `make args` builds run: their recipes and their prerequisites',
/// read from the Makefile (its first target when `args` names none).
fn make_needs(
    dir: &Path,
    args: &[&str],
    check: &str,
    needs: &mut Needs,
    seen: &mut BTreeSet<String>,
) {
    let (mut dir, mut file, mut targets) = (dir.to_path_buf(), None, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "-C" | "--directory" => {
                if let Some(sub) = args.next() {
                    dir = dir.join(sub);
                }
            }
            "-f" | "--file" | "--makefile" => file = args.next().map(PathBuf::from),
            arg if arg.starts_with('-') || arg.contains('=') => {}
            arg if arg.chars().all(|c| c.is_ascii_digit()) => {}
            target => targets.push(target.to_owned()),
        }
    }
    let file = match file {
        Some(file) => dir.join(file),
        None => match ["GNUmakefile", "makefile", "Makefile"]
            .iter()
            .map(|name| dir.join(name))
            .find(|path| path.is_file())
        {
            Some(file) => file,
            None => return,
        },
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return;
    };
    let (first, rules) = make_rules(&text);
    if targets.is_empty() {
        targets.extend(first);
    }
    while let Some(target) = targets.pop() {
        if !seen.insert(format!("{}:{target}", file.display())) {
            continue;
        }
        let Some((prerequisites, recipe)) = rules.get(&target) else {
            continue;
        };
        targets.extend(prerequisites.iter().cloned());
        for line in recipe {
            let line = line.trim_start_matches(['@', '-', '+', ' ', '\t']);
            let line = line.replace("$(MAKE)", "make").replace("${MAKE}", "make");
            command_needs(&dir, &line, check, needs, seen);
        }
    }
}

/// Each target of a Makefile, with its prerequisites and its recipe's lines.
type Rules = BTreeMap<String, (Vec<String>, Vec<String>)>;

/// A Makefile's rules, and its first target (make's default goal).
fn make_rules(text: &str) -> (Option<String>, Rules) {
    let mut lines = Vec::new();
    let mut pending = String::new();
    for line in text.lines() {
        match line.strip_suffix('\\') {
            Some(start) => {
                pending.push_str(start);
                pending.push(' ');
            }
            None => {
                pending.push_str(line);
                lines.push(std::mem::take(&mut pending));
            }
        }
    }
    let mut rules = Rules::new();
    let (mut first, mut current) = (None, Vec::<String>::new());
    for line in lines {
        if let Some(recipe) = line.strip_prefix('\t') {
            for target in &current {
                rules
                    .entry(target.clone())
                    .or_default()
                    .1
                    .push(recipe.to_owned());
            }
            continue;
        }
        let text = line.split('#').next().unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        current.clear();
        let Some((names, rest)) = text.split_once(':') else {
            continue;
        };
        // Assignments (`A := b`, `A = b:c`) aren't rules.
        if rest.starts_with('=') || names.contains('=') {
            continue;
        }
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let (prerequisites, inline) = rest.split_once(';').unwrap_or((rest, ""));
        for name in names.split_whitespace() {
            let rule = rules.entry(name.to_owned()).or_default();
            rule.0.extend(
                prerequisites
                    .split_whitespace()
                    .filter(|p| *p != "|")
                    .map(str::to_owned),
            );
            if !inline.trim().is_empty() {
                rule.1.push(inline.trim().to_owned());
            }
            if first.is_none() && !name.starts_with('.') && !name.contains('%') {
                first = Some(name.to_owned());
            }
            current.push(name.to_owned());
        }
    }
    (first, rules)
}

/// What the repository asks of a tool's version, and where it says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// `engines.node` (or another package manager's), `.nvmrc`, `requires-python`,
    /// `.python-version`, `go.mod` or `global.json`; of a project folder also the other
    /// sources [`crate::toolsets`] reads.
    pub from: String,
    /// What it says: `>=20`, `20`, `>=3.12`, `1.22`, `8.0.100`.
    pub version: String,
    /// global.json's `rollForward` (`latestPatch` when it says none).
    pub roll_forward: Option<String>,
}

impl Wanted {
    pub(crate) fn new(from: &str, version: &str) -> Self {
        Self {
            from: from.to_owned(),
            version: version.to_owned(),
            roll_forward: None,
        }
    }

    /// `engines.node >=20`, `go.mod's go 1.22`, `global.json's SDK 8.0.100`.
    pub fn describe(&self) -> String {
        match self.from.as_str() {
            "go.mod" => format!("go.mod's go {}", self.version),
            "global.json" => format!("global.json's SDK {}", self.version),
            from => format!("{from} {}", self.version),
        }
    }

    /// Whether the version `have` meets it. None: it can't tell (`lts/iron`, a range it
    /// can't read).
    pub fn allows(&self, have: &str) -> Option<bool> {
        let numbers = parts(have)?;
        let mut unreadable = false;
        for alternative in self.alternatives() {
            match alternative {
                Some(limits) if self.meets(&limits, have, numbers) => return Some(true),
                Some(_) => {}
                None => unreadable = true,
            }
        }
        (!unreadable).then_some(false)
    }

    /// Whether `have`, with these `numbers`, meets all of `limits`. Its prerelease is compared
    /// with that of each limit's own version, where that has the same numbers.
    fn meets(&self, limits: &[Limit], have: &str, numbers: [u64; 3]) -> bool {
        let global = self.from == "global.json";
        let semver = self.semver();
        let pinned = [Bound::AtLeast(numbers), Bound::AtMost(numbers)]
            .iter()
            .all(|only| limits.iter().any(|limit| limit.bound == *only));
        limits.iter().all(|limit| {
            let version = limit.version;
            let named = prerelease(version, semver);
            let order = if parts(version) == Some(numbers) {
                by_prerelease(prerelease(have, semver), named, semver)
            } else {
                Ordering::Equal
            };
            // Whether a prerelease is too old for a range that starts at its release. Where it
            // isn't, `rustc 1.92.0-nightly` builds a crate whose minimum is 1.92. A limit that
            // names a prerelease itself, or excludes one version, always means just that one.
            let strict = pinned
                || global
                || named.is_some()
                || matches!(limit.bound, Bound::Not(_))
                || (semver && given_parts(version).is_some_and(|given| given.len() == 3));
            let order = if strict {
                order
            } else {
                order.max(Ordering::Equal)
            };
            limit.bound.allows(&numbers, order)
        })
    }

    /// Whether its versions are written and ordered as semver has it.
    fn semver(&self) -> bool {
        let from = self.from.as_str();
        matches!(
            from,
            "global.json" | "packageManager" | ".nvmrc" | ".node-version"
        ) || from.starts_with("engines.")
            || from.starts_with("devEngines.")
    }

    /// Whether some version meets both it and `other`. None: it can't tell.
    pub(crate) fn agrees(&self, other: &Self) -> Option<bool> {
        if self.version == other.version {
            return Some(true);
        }
        let mut unreadable = false;
        for mine in self.alternatives() {
            for theirs in other.alternatives() {
                match (&mine, theirs) {
                    (Some(mine), Some(theirs)) if self.overlaps(mine, other, &theirs) => {
                        return Some(true);
                    }
                    (Some(_), Some(_)) => {}
                    _ => unreadable = true,
                }
            }
        }
        (!unreadable).then_some(false)
    }

    /// Whether some version meets both its `mine` and `other`'s `theirs`: the first release
    /// their numbers allow, a version they name, the one right after a prerelease they name, or
    /// an early prerelease of a version they name (`22` and `<22.0.0` both allow one).
    fn overlaps(&self, mine: &[Limit], other: &Self, theirs: &[Limit]) -> bool {
        let both = |have: &str| {
            parts(have).is_some_and(|numbers| {
                self.meets(mine, have, numbers) && other.meets(theirs, have, numbers)
            })
        };
        let limits = [mine, theirs].concat();
        let release = first_release(&limits).map(|[a, b, c]| format!("{a}.{b}.{c}"));
        // Only semver takes `-0`, its first prerelease, for one.
        let semver = self.semver() && other.semver();
        let early: &[&str] = if semver { &["0"] } else { &["a.0", "dev.0"] };
        release.is_some_and(|release| both(&release))
            || limits.iter().any(|limit| {
                let named = limit.version.split('+').next().unwrap_or_default();
                both(named)
                    || both(&format!("{named}.0"))
                    || parts(named).is_some_and(|[a, b, c]| {
                        early.iter().any(|pre| both(&format!("{a}.{b}.{c}-{pre}")))
                    })
            })
    }

    /// The lowest version that may meet it (0.0.0 when that can't be told).
    pub(crate) fn lowest(&self) -> [u64; 3] {
        let alternatives = self.alternatives();
        let lowest = alternatives.iter().flatten().map(|limits| lowest(limits));
        lowest.min().unwrap_or_default()
    }

    /// The sets of conditions of which a version has to meet one. None in place of a set it
    /// can't read.
    fn alternatives(&self) -> Vec<Option<Vec<Limit<'_>>>> {
        vec![match self.from.as_str() {
            from if from.starts_with("engines.") || from.starts_with("devEngines.") => {
                return self.version.split("||").map(npm_comparators).collect();
            }
            ".nvmrc"
            | ".node-version"
            | ".python-version"
            | ".java-version"
            | ".tool-versions"
            | "mise.toml"
            | "packageManager"
            | "rust-toolchain.toml"
            | "rust-toolchain" => given_parts(&self.version)
                .filter(|given| !given.is_empty())
                .and_then(|_| npm_bounds("=", &self.version)),
            "requires-python" => pep440_bounds(&self.version),
            "global.json" => parts(&self.version).map(|want| {
                let roll_forward = self.roll_forward.as_deref().unwrap_or("latestPatch");
                limits(&self.version, sdk_bounds(want, roll_forward))
            }),
            // The SDK of the highest one builds the lower ones too.
            from if from.starts_with("TargetFramework") => {
                let sdks = self.version.split(';').filter_map(framework_sdk);
                sdks.max().map(|sdk| limits("", vec![Bound::AtLeast(sdk)]))
            }
            _ => {
                parts(&self.version).map(|least| limits(&self.version, vec![Bound::AtLeast(least)]))
            }
        }]
    }

    /// The lowest version it allows, for the fix, and whether only that one will do (a
    /// version file's `20` asks for Node 20, not later).
    fn floor(&self) -> Option<(String, bool)> {
        match self.from.as_str() {
            from if from.starts_with("engines.") => {
                let alternatives = self.version.split("||").map(npm_comparators);
                let floors = alternatives.map(|bounds| bounds.map(|b| lowest(&b)));
                let floor = floors.collect::<Option<Vec<_>>>()?.into_iter().min()?;
                (floor != [0, 0, 0]).then(|| (short(floor), false))
            }
            ".nvmrc" | ".python-version" => {
                let given = given_parts(&self.version)?;
                (!given.is_empty()).then(|| (self.version.trim_start_matches('v').to_owned(), true))
            }
            "requires-python" => {
                let floor = lowest(&pep440_bounds(&self.version)?);
                (floor != [0, 0, 0]).then(|| (short(floor), false))
            }
            "global.json" => Some((self.version.clone(), true)),
            _ => Some((self.version.clone(), false)),
        }
    }
}

/// What the repository in `folder` asks of `tool`'s version.
pub fn wanted(folder: &Path, tool: Tool) -> Vec<Wanted> {
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).ok();
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).ok();
    let mut wanted = Vec::new();
    match tool {
        Tool::Node | Tool::Npm | Tool::Pnpm | Tool::Yarn => {
            let key = tool.program();
            if let Some(range) = read("package.json").and_then(|text| engines(&json(&text)?, key)) {
                wanted.push(Wanted::new(&format!("engines.{key}"), &range));
            }
            if tool == Tool::Node
                && let Some(version) = read(".nvmrc").and_then(|text| version_file(&text))
            {
                wanted.push(Wanted::new(".nvmrc", &version));
            }
        }
        Tool::Python => {
            if let Some(spec) = read("pyproject.toml").and_then(|text| requires_python(&text)) {
                wanted.push(Wanted::new("requires-python", &spec));
            }
            if let Some(version) = read(".python-version").and_then(|text| version_file(&text)) {
                wanted.push(Wanted::new(".python-version", &version));
            }
        }
        Tool::Go => {
            if let Some(version) = read("go.mod").and_then(|text| go_directive(&text, "go")) {
                wanted.push(Wanted::new("go.mod", &version));
            }
        }
        Tool::Dotnet => {
            if let Some((version, roll_forward)) =
                read("global.json").and_then(|text| global_sdk(&json(&text)?))
            {
                wanted.push(Wanted {
                    roll_forward,
                    ..Wanted::new("global.json", &version)
                });
            }
        }
        _ => {}
    }
    wanted
}

/// `engines.<key>` in a package.json.
pub(crate) fn engines(package: &serde_json::Value, key: &str) -> Option<String> {
    let range = package.get("engines")?.get(key)?.as_str()?.trim();
    (!range.is_empty()).then(|| range.to_owned())
}

/// The version a version file (.nvmrc, .python-version) names: its first line that isn't a
/// comment.
pub(crate) fn version_file(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
}

/// `requires-python` in a pyproject.toml's `[project]` table.
fn requires_python(pyproject: &str) -> Option<String> {
    let mut table = String::new();
    for line in pyproject.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            table = header.trim_end_matches(']').trim().to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if table == "project" && key.trim() == "requires-python" {
            let value = value.split('#').next().unwrap_or_default().trim();
            let value = value.trim_matches(['"', '\'']).trim();
            return (!value.is_empty()).then(|| value.to_owned());
        }
    }
    None
}

/// The word after `word` on a line of a go.mod: after `go`, the oldest Go that builds the module.
pub(crate) fn go_directive(go_mod: &str, word: &str) -> Option<String> {
    go_mod.lines().find_map(|line| {
        let mut words = line.split("//").next()?.split_whitespace();
        (words.next()? == word).then(|| words.next().map(str::to_owned))?
    })
}

/// global.json's `sdk.version`, and its `rollForward`.
pub(crate) fn global_sdk(global: &serde_json::Value) -> Option<(String, Option<String>)> {
    let sdk = global.get("sdk")?;
    let version = sdk.get("version")?.as_str()?.trim().to_owned();
    let roll_forward = sdk
        .get("rollForward")
        .and_then(|r| r.as_str())
        .map(str::to_owned);
    Some((version, roll_forward))
}

/// A version's first three numbers (`v18.17.0`, `go1.22.1`, `3.13.0rc1`, `21`), the missing
/// ones 0.
fn parts(version: &str) -> Option<[u64; 3]> {
    let version = version.trim().trim_start_matches(['v', 'V', '=']);
    let version = version.strip_prefix("go").unwrap_or(version);
    let given = given_parts(version)?;
    (!given.is_empty()).then(|| pad(&given))
}

/// The numbers a version gives, up to three, before a wildcard or a prerelease: `20.10.x`
/// gives 20 and 10, `*` none. None when it isn't a version (`lts/iron`).
fn given_parts(version: &str) -> Option<Vec<u64>> {
    let version = version.trim().trim_start_matches(['v', 'V']);
    let mut given = Vec::new();
    if version.is_empty() {
        return Some(given);
    }
    for part in version.split('.').take(3) {
        if matches!(part, "x" | "X" | "*") {
            break;
        }
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        // One that is too large for this is no version, and can be counted on from.
        given.push(digits.parse::<u32>().ok()?.into());
        if digits.len() < part.len() {
            break;
        }
    }
    Some(given)
}

/// A version's prerelease: `preview.1` of `9.0.100-preview.1`, `rc1` of `3.13.0rc1`. What else
/// follows the numbers is one only in a `semver` version: Java's `21.0.2-tem` names a vendor,
/// Rust's `1.92.0-x86_64-pc-windows-msvc` a machine.
fn prerelease(version: &str, semver: bool) -> Option<&str> {
    const WORDS: [&str; 11] = [
        "a", "alpha", "b", "beta", "c", "dev", "ea", "nightly", "pre", "preview", "rc",
    ];
    let version = version.trim().trim_start_matches(['v', 'V', '=']);
    let version = version.strip_prefix("go").unwrap_or(version);
    let version = version.split('+').next()?;
    let suffix = version.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let suffix = suffix.strip_prefix('-').unwrap_or(suffix);
    let word = suffix.split(|c: char| !c.is_ascii_alphabetic()).next()?;
    let known = if semver {
        suffix.starts_with(|c: char| c.is_ascii_alphanumeric()) && !matches!(word, "x" | "X")
    } else {
        WORDS.contains(&word.to_ascii_lowercase().as_str())
    };
    known.then_some(suffix)
}

/// The order of two versions with the same numbers: a prerelease comes before its release, and
/// `rc.2` before `rc.10`. Those that aren't `semver` go by [`stages`].
fn by_prerelease(mine: Option<&str>, theirs: Option<&str>, semver: bool) -> Ordering {
    let (Some(mine), Some(theirs)) = (mine, theirs) else {
        return mine.is_none().cmp(&theirs.is_none());
    };
    if !semver {
        return stages(mine).cmp(&stages(theirs));
    }
    // A number comes before a word, and a longer number after a shorter one.
    let key = |part: &str| {
        let number = part.bytes().all(|b| b.is_ascii_digit());
        let digits = if number { part.len() } else { 0 };
        (!number, digits, part.to_owned())
    };
    mine.split('.').map(key).cmp(theirs.split('.').map(key))
}

/// What orders a prerelease as Python has it (PEP 440), each word with its number: `a1.dev2`
/// before `a1`, `a1` before `b1`, `rc2` before `rc10`, and `c1` as `rc1`. It stops at a word that
/// says no stage, such as a machine's name.
fn stages(prerelease: &str) -> Vec<(u8, u64)> {
    const END: (u8, u64) = (1, 0);
    let mut stages = Vec::new();
    let mut rest = prerelease;
    loop {
        rest = rest.trim_start_matches(['.', '-', '_']);
        let (word, after) = rest.split_at(
            rest.find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len()),
        );
        let after = after.trim_start_matches(['.', '-', '_']);
        let digits = after
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after.len());
        let (number, after) = after.split_at(digits);
        let stage = match word.to_ascii_lowercase().as_str() {
            "dev" | "nightly" => 0,
            "" if !number.is_empty() => 2,
            "a" | "alpha" => 3,
            "b" | "beta" | "ea" => 4,
            "c" | "pre" | "preview" | "rc" => 5,
            "post" => 6,
            _ => break,
        };
        // One without a number is the first, and one too long to count comes last.
        let number = match number {
            "" => 0,
            number => number.parse().unwrap_or(u64::MAX),
        };
        stages.push((stage, number));
        rest = after;
    }
    stages.push(END);
    stages
}

fn pad(given: &[u64]) -> [u64; 3] {
    let mut full = [0; 3];
    for (slot, part) in full.iter_mut().zip(given) {
        *slot = *part;
    }
    full
}

/// The first version after every one that starts with the first `n` of `given`:
/// `20.10` and 2 give 20.11.0.
fn after(given: &[u64], n: usize) -> [u64; 3] {
    let mut next = pad(&given[..n]);
    next[n - 1] += 1;
    next
}

/// `20.10.0` as `20.10`, `20.0.0` as `20`, `8.0.100` as it is.
fn short(version: [u64; 3]) -> String {
    let mut parts: Vec<String> = version.iter().map(u64::to_string).collect();
    while parts.len() > 1 && parts.last().is_some_and(|p| p == "0") {
        parts.pop();
    }
    parts.join(".")
}

/// One condition on a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    AtLeast([u64; 3]),
    Above([u64; 3]),
    AtMost([u64; 3]),
    Below([u64; 3]),
    Not([u64; 3]),
    /// Not from the first (included) to the second (excluded): `!=3.11.*`.
    Outside([u64; 3], [u64; 3]),
}

impl Bound {
    /// Whether `have` meets it; `tie` is how it compares with a version of the same numbers.
    fn allows(self, have: &[u64; 3], tie: Ordering) -> bool {
        let order = |v: [u64; 3]| have.cmp(&v).then(tie);
        match self {
            Self::AtLeast(v) => order(v).is_ge(),
            Self::Above(v) => order(v).is_gt(),
            Self::AtMost(v) => order(v).is_le(),
            Self::Below(v) => order(v).is_lt(),
            Self::Not(v) => order(v).is_ne(),
            Self::Outside(from, to) => *have < from || *have >= to,
        }
    }
}

/// A condition, with the version the repository names for it (empty when it names none), whose
/// prerelease counts for this condition only.
#[derive(Debug, Clone, Copy)]
struct Limit<'a> {
    bound: Bound,
    version: &'a str,
}

/// The conditions `bounds` that `version` sets.
fn limits(version: &str, bounds: Vec<Bound>) -> Vec<Limit<'_>> {
    let limit = |bound| Limit { bound, version };
    bounds.into_iter().map(limit).collect()
}

/// The lowest version `limits` start from (0.0.0 when they don't say).
fn lowest(limits: &[Limit]) -> [u64; 3] {
    limits
        .iter()
        .filter_map(|limit| match limit.bound {
            Bound::AtLeast(v) => Some(v),
            Bound::Above([major, minor, patch]) => Some([major, minor, patch + 1]),
            _ => None,
        })
        .max()
        .unwrap_or([0, 0, 0])
}

/// The first version that meets all of `limits` by its numbers alone.
fn first_release(limits: &[Limit]) -> Option<[u64; 3]> {
    let mut version = lowest(limits);
    let unmet = |version: [u64; 3]| {
        let mut bounds = limits.iter().map(|limit| limit.bound);
        bounds.find(|bound| !bound.allows(&version, Ordering::Equal))
    };
    while let Some(bound) = unmet(version) {
        version = match bound {
            Bound::Not([major, minor, patch]) => [major, minor, patch + 1],
            Bound::Outside(_, to) => to,
            _ => return None,
        };
    }
    Some(version)
}

/// The conditions of one alternative of an npm range.
fn npm_comparators(alternative: &str) -> Option<Vec<Limit<'_>>> {
    let alternative = alternative.trim();
    if let Some((low, high)) = alternative.split_once(" - ") {
        let mut bounds = npm_bounds(">=", low.trim())?;
        bounds.extend(npm_bounds("<=", high.trim())?);
        return Some(bounds);
    }
    let is_op = |c: char| matches!(c, '<' | '>' | '=' | '^' | '~');
    let mut words = alternative.split_whitespace();
    let mut bounds = Vec::new();
    while let Some(word) = words.next() {
        let (op, version) = word.split_at(word.find(|c: char| !is_op(c)).unwrap_or(word.len()));
        // `>= 18` has its operator apart from its version.
        let version = if version.is_empty() {
            words.next()?
        } else {
            version
        };
        bounds.extend(npm_bounds(op, version)?);
    }
    Some(bounds)
}

/// The conditions `op version` sets, `version` partial or not (`>20` means 21 or later).
fn npm_bounds<'a>(op: &str, version: &'a str) -> Option<Vec<Limit<'a>>> {
    use Bound::*;
    let given = given_parts(version)?;
    let (full, n) = (pad(&given), given.len());
    let bounds = match (op, n) {
        ("" | "=" | ">=" | "<=" | "^" | "~", 0) => Vec::new(),
        (_, 0) => return None,
        ("" | "=", 3) => vec![AtLeast(full), AtMost(full)],
        ("" | "=", n) => vec![AtLeast(full), Below(after(&given, n))],
        (">=", _) => vec![AtLeast(full)],
        (">", 3) => vec![Above(full)],
        (">", n) => vec![AtLeast(after(&given, n))],
        ("<", _) => vec![Below(full)],
        ("<=", 3) => vec![AtMost(full)],
        ("<=", n) => vec![Below(after(&given, n))],
        ("~", 1) => vec![AtLeast(full), Below(after(&given, 1))],
        ("~", _) => vec![AtLeast(full), Below(after(&given, 2))],
        ("^", n) => {
            // Up to the first part that isn't 0 stays as it is.
            let fixed = given.iter().position(|&p| p != 0).map_or(n, |i| i + 1);
            vec![AtLeast(full), Below(after(&given, fixed.min(n)))]
        }
        _ => return None,
    };
    Some(limits(version, bounds))
}

/// The conditions of PEP 440 specifiers (`requires-python`): `>=3.12`, `>=3.10,<4`,
/// `~=3.11`, `==3.12.*`, `!=3.11.*`. None when it can't read them.
fn pep440_bounds(spec: &str) -> Option<Vec<Limit<'_>>> {
    use Bound::*;
    let mut bounds = Vec::new();
    for clause in spec.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let (op, version) = clause.split_at(clause.find(|c: char| c.is_ascii_digit())?);
        let version = version.trim();
        let wildcard = version.ends_with(".*");
        let given = given_parts(version.trim_end_matches(".*"))?;
        if given.is_empty() {
            return None;
        }
        let (full, n) = (pad(&given), given.len());
        let set = match (op.trim(), wildcard) {
            ("==", true) => vec![AtLeast(full), Below(after(&given, n))],
            ("==" | "===", false) => vec![AtLeast(full), AtMost(full)],
            ("!=", true) => vec![Outside(full, after(&given, n))],
            ("!=", false) => vec![Not(full)],
            (">=", false) => vec![AtLeast(full)],
            (">", false) => vec![Above(full)],
            ("<=", false) => vec![AtMost(full)],
            ("<", false) => vec![Below(full)],
            ("~=", false) if n >= 2 => vec![AtLeast(full), Below(after(&given, n - 1))],
            _ => return None,
        };
        bounds.extend(limits(version, set));
    }
    Some(bounds)
}

/// The .NET SDKs that serve global.json's `want` with its `roll_forward` policy
/// (`latestPatch`: the same feature band, 8.0.1xx).
fn sdk_bounds(want: [u64; 3], roll_forward: &str) -> Vec<Bound> {
    use Bound::*;
    let [major, minor, patch] = want;
    let below = match roll_forward.to_ascii_lowercase().as_str() {
        "disable" => return vec![AtLeast(want), AtMost(want)],
        "patch" | "latestpatch" => [major, minor, (patch / 100 + 1) * 100],
        "feature" | "latestfeature" => [major, minor + 1, 0],
        "minor" | "latestminor" => [major + 1, 0, 0],
        _ => return vec![AtLeast(want)],
    };
    vec![AtLeast(want), Below(below)]
}

/// The first .NET SDK for a target framework (`net8.0`, `net8.0-windows`, `netcoreapp3.1`).
/// None for .NET Framework (`net48`) and .NET Standard, which name no SDK.
fn framework_sdk(framework: &str) -> Option<[u64; 3]> {
    let version = framework.trim().strip_prefix("net")?;
    let version = version.strip_prefix("coreapp").unwrap_or(version);
    let version = version.split('-').next()?;
    version.contains('.').then(|| parts(version))?
}

/// The version in what a tool said (`v18.17.0`, `Python 3.12.1`, `go version go1.22.1
/// linux/amd64`, `openjdk version "21" 2023-09-19`, `GNU Make 4.3`).
fn version_in(said: &str) -> Option<String> {
    said.split(|c: char| c.is_whitespace() || c == '"')
        .map(|word| {
            let word = word.trim_start_matches(['v', 'V']);
            word.strip_prefix("go").unwrap_or(word)
        })
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .map(|word| word.trim_end_matches([',', ')', ';']).to_owned())
}

/// The program `name` in the folders of `path` (a PATH): on Windows its .exe, .cmd, .bat
/// or .com.
pub fn find_program(path: &OsStr, name: &str) -> Option<PathBuf> {
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ".com"]
    } else {
        &[""]
    };
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| {
            extensions
                .iter()
                .map(move |ext| dir.join(format!("{name}{ext}")))
        })
        .find(|file| runnable(file))
}

#[cfg(unix)]
fn runnable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runnable(file: &Path) -> bool {
    file.is_file()
}

/// `path` (a PATH) with each folder's full path, so that it leads to the same ones from any
/// folder. An empty one is the current folder on Unix, and none on Windows.
fn absolute_path(path: &OsStr) -> Result<OsString, String> {
    let absolute = |dir: PathBuf| match dir.as_os_str().is_empty() {
        true if cfg!(windows) => Ok(dir),
        true => std::env::current_dir(),
        false => std::path::absolute(dir),
    };
    let dirs: std::io::Result<Vec<_>> = std::env::split_paths(path).map(absolute).collect();
    let dirs = dirs.map_err(|e| format!("a folder on PATH has no full path: {e}"))?;
    std::env::join_paths(dirs).map_err(|e| format!("PATH can't have its folders' full paths: {e}"))
}

/// Runs `program args` in `dir` with `path` as PATH; what it said (on standard output, else
/// on standard error, where `java -version` answers), or why it failed. It downloads,
/// installs and prompts for nothing.
fn run(program: &Path, args: &[&str], dir: &Path, path: &OsStr) -> Result<String, String> {
    let program = std::path::absolute(program).map_err(|e| e.to_string())?;
    let path = absolute_path(path)?;
    let mut tries = 0;
    let out = loop {
        let started = Command::new(&program)
            .args(args)
            .current_dir(dir)
            .env("PATH", &path)
            .env("COREPACK_ENABLE_NETWORK", "0")
            .env("COREPACK_ENABLE_DOWNLOAD_PROMPT", "0")
            .env("GOTOOLCHAIN", "local")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("UV_OFFLINE", "1")
            .env("UV_PYTHON_DOWNLOADS", "never")
            .env("DOTNET_NOLOGO", "1")
            .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
            .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1")
            .stdin(Stdio::null())
            .output();
        match started {
            Ok(out) => break out,
            // A program written a moment ago may still be busy (ETXTBSY) for a moment.
            Err(e) if tries < 3 && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        let said = [stderr.trim(), stdout.trim()]
            .into_iter()
            .find_map(|text| text.lines().map(str::trim).find(|l| !l.is_empty()));
        return Err(said.map_or_else(|| out.status.to_string(), str::to_owned));
    }
    Ok(if stdout.trim().is_empty() {
        stderr.into_owned()
    } else {
        stdout.into_owned()
    })
}

/// The folder's virtual environment (`.venv` or `venv`), whose Python and pytest its checks
/// get.
struct Venv {
    name: &'static str,
    bin: PathBuf,
}

fn virtual_env(folder: &Path) -> Option<Venv> {
    let name = [".venv", "venv"]
        .into_iter()
        .find(|name| folder.join(name).join("pyvenv.cfg").is_file())?;
    let bin = if cfg!(windows) { "Scripts" } else { "bin" };
    Some(Venv {
        name,
        bin: folder.join(name).join(bin),
    })
}

/// What `doctor` found of one tool a shared folder's checks need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCheck {
    /// The line's name: `node <share>`.
    pub what: String,
    pub tool: Tool,
    /// The folder's checks that need it, by name.
    pub checks: Vec<String>,
    /// Its version; None when it isn't installed or doesn't answer.
    pub version: Option<String>,
    /// What the repository asks of its version.
    pub wanted: Vec<Wanted>,
    /// The first of those its version doesn't meet.
    pub unmet: Option<Wanted>,
    /// What is as it should be.
    pub notes: Vec<String>,
    /// What is wrong, each with its fix.
    pub problems: Vec<String>,
    /// The first problem's fix, which names no paths: what peers learn.
    pub fix: Option<String>,
}

impl ToolCheck {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// What is right, then what is wrong.
    pub fn detail(&self) -> String {
        let parts: Vec<&str> = self
            .notes
            .iter()
            .chain(&self.problems)
            .map(String::as_str)
            .collect();
        parts.join("; ")
    }

    fn problem(&mut self, what: String, fix: String) {
        self.problems.push(format!("{what}; fix: {fix}"));
        self.fix.get_or_insert(fix);
    }
}

/// A shared folder [`check_tools`] checks.
struct Folder<'a> {
    share: &'a str,
    dir: &'a Path,
    /// The PATH its checks get.
    path: &'a OsStr,
    needs: &'a Needs,
    venv: Option<Venv>,
}

/// Checks each tool besides Rust's that the checks (name → command) of the folder shared as
/// `share` at `folder` need, as `path` (a PATH) finds them: whether it is there, its version
/// against what the repository asks for, and each problem's fix. Empty when no check needs
/// one, or the folder doesn't exist. It only asks each tool its version.
pub fn check_tools(
    share: &str,
    folder: &Path,
    checks: &BTreeMap<String, String>,
    path: &OsStr,
) -> Vec<ToolCheck> {
    if !folder.is_dir() {
        return Vec::new();
    }
    let needs = check_needs(folder, checks);
    let folder = Folder {
        share,
        dir: folder,
        path,
        needs: &needs,
        venv: virtual_env(folder),
    };
    needs
        .tools
        .iter()
        .map(|(tool, by)| check_tool(&folder, *tool, by))
        .collect()
}

/// `the test check needs it`, `the lint and test checks need it`.
fn needed_by(checks: &[String]) -> String {
    match checks {
        [one] => format!("the {one} check needs it"),
        [rest @ .., last] => format!("the {} and {last} checks need it", rest.join(", ")),
        [] => "a check needs it".to_owned(),
    }
}

fn check_tool(folder: &Folder, tool: Tool, by: &BTreeSet<String>) -> ToolCheck {
    let wanted = wanted(folder.dir, tool);
    let mut check = ToolCheck {
        what: format!("{} {}", tool.program(), folder.share),
        tool,
        checks: by.iter().cloned().collect(),
        version: None,
        wanted: wanted.clone(),
        unmet: None,
        notes: Vec::new(),
        problems: Vec::new(),
        fix: None,
    };
    let floor = wanted
        .iter()
        .find_map(Wanted::floor)
        .map(|(floor, _)| floor);
    let on_path = |name: &str| find_program(folder.path, name);
    let in_venv = |name: &str| {
        let venv = folder.venv.as_ref()?;
        Some((find_program(venv.bin.as_os_str(), name)?, venv.name))
    };
    let programs: Vec<(PathBuf, Option<&str>)> = match tool {
        Tool::Python => match in_venv("python") {
            Some((python, venv)) => vec![(python, Some(venv))],
            None => match folder.needs.python.as_deref() {
                Some(name) => on_path(name).into_iter().map(|p| (p, None)).collect(),
                None => ["python3", "python"]
                    .into_iter()
                    .filter_map(on_path)
                    .map(|p| (p, None))
                    .collect(),
            },
        },
        Tool::Pytest => in_venv("pytest")
            .map(|(pytest, venv)| (pytest, Some(venv)))
            .into_iter()
            .chain(on_path("pytest").map(|p| (p, None)))
            .collect(),
        _ => on_path(tool.program())
            .map(|p| (p, None))
            .into_iter()
            .collect(),
    };
    if programs.is_empty() {
        let missing = format!(
            "{} isn't installed (not on PATH) and {}",
            tool.name(),
            needed_by(&check.checks)
        );
        check.problem(missing, tool.install(floor.as_deref()));
        return check;
    }
    let mut failure = None;
    let mut answer = None;
    for (program, venv) in &programs {
        match run(program, tool.version_args(), folder.dir, folder.path) {
            Ok(said) => {
                answer = Some((said, *venv));
                break;
            }
            Err(said) => {
                failure.get_or_insert(said);
            }
        }
    }
    let Some((said, venv)) = answer else {
        let asked = format!("{} {}", tool.program(), tool.version_args().join(" "));
        let failed = format!("{asked} failed: {}", failure.unwrap_or_default());
        check.problem(failed, tool.install(floor.as_deref()));
        return check;
    };
    if tool == Tool::Dotnet {
        check_sdks(&mut check, &said);
        return check;
    }
    let Some(version) = version_in(&said) else {
        check
            .notes
            .push(format!("{} answers without a version", tool.name()));
        return check;
    };
    check.version = Some(version.clone());
    let place = venv.map(|venv| format!(" in {venv}")).unwrap_or_default();
    let name = tool.name();
    let mut met = Vec::new();
    for want in &wanted {
        let describe = want.describe();
        match want.allows(&version) {
            Some(true) => met.push(describe),
            Some(false) => {
                check.unmet.get_or_insert_with(|| want.clone());
                let (problem, fix) = match want.floor() {
                    Some((floor, true)) => (
                        format!("{name} {version}{place} doesn't match {describe}"),
                        tool.upgrade(&floor, true),
                    ),
                    Some((floor, false)) if parts(&version) < parts(&floor) => (
                        format!("{name} {version}{place} is older than {describe}"),
                        tool.upgrade(&floor, false),
                    ),
                    _ => (
                        format!("{name} {version}{place} doesn't meet {describe}"),
                        format!("install a {name} version {describe} allows"),
                    ),
                };
                check.problem(problem, fix);
            }
            None => check
                .notes
                .push(format!("can't compare {name} {version} with {describe}")),
        }
    }
    if check.problems.is_empty() || !met.is_empty() {
        let mut found = format!("{name} {version}{place}");
        if !met.is_empty() {
            found.push_str(&format!(" meets {}", met.join(" and ")));
        }
        check.notes.insert(0, found);
    }
    check
}

/// The .NET SDKs `dotnet --list-sdks` listed (`8.0.100 [/usr/share/dotnet/sdk]`), against
/// the one global.json asks for.
fn check_sdks(check: &mut ToolCheck, listed: &str) {
    let sdks: Vec<(String, [u64; 3])> = listed
        .lines()
        .filter_map(|line| {
            let version = line.split_whitespace().next()?;
            Some((version.to_owned(), parts(version)?))
        })
        .collect();
    let want = check.wanted.first().cloned();
    let Some(newest) = sdks.iter().max_by_key(|(_, v)| *v).map(|(s, _)| s.clone()) else {
        let fix = Tool::Dotnet.install(want.as_ref().map(|w| w.version.as_str()));
        check.problem("dotnet has no .NET SDK, only a runtime".to_owned(), fix);
        return;
    };
    let Some(want) = want else {
        check.notes.push(format!(".NET SDK {newest}"));
        check.version = Some(newest);
        return;
    };
    let chosen = sdks
        .iter()
        .filter(|(version, _)| want.allows(version) == Some(true))
        .max_by_key(|(_, v)| *v);
    match chosen {
        Some((version, _)) => {
            check.version = Some(version.clone());
            check
                .notes
                .push(format!(".NET SDK {version} meets {}", want.describe()));
        }
        None => {
            let installed: Vec<&str> = sdks.iter().map(|(v, _)| v.as_str()).collect();
            check.version = Some(newest);
            let problem = format!(
                "the .NET SDK {} that global.json asks for isn't installed (it has {})",
                want.version,
                installed.join(", ")
            );
            check.problem(problem, Tool::Dotnet.upgrade(&want.version, true));
            check.unmet = Some(want);
        }
    }
}

/// The machine's own versions of its tools, as a PATH finds them. Each tool is asked once, when
/// a folder first asks for it, and beside its program: in a repository's folder it could answer
/// for that folder (rustup, Corepack) or run what is in it (Yarn's `yarnPath`).
pub(crate) struct Machine<'a> {
    path: &'a OsStr,
    /// The work drive that isn't mounted, which may have some of them.
    drive: Option<&'a MissingDrive>,
    asked: BTreeMap<Tool, Own>,
}

enum Own {
    Missing,
    /// It isn't on PATH, which the drive that isn't mounted explains.
    Unmounted,
    /// It is there, but its version can't be told; why.
    Unknown(String),
    /// More than one only of the .NET SDK.
    Versions(Vec<String>),
}

impl<'a> Machine<'a> {
    pub(crate) fn new(path: &'a OsStr, drive: Option<&'a MissingDrive>) -> Self {
        let asked = BTreeMap::new();
        Self { path, drive, asked }
    }

    fn own(&mut self, tool: Tool) -> &Own {
        let (path, drive) = (self.path, self.drive);
        self.asked.entry(tool).or_insert_with(|| {
            let names = match tool {
                Tool::Python => vec!["python3", "python"],
                _ => vec![tool.program()],
            };
            let mut own = Own::Missing;
            for program in names.iter().filter_map(|name| find_program(path, name)) {
                let dir = program.parent().unwrap_or(Path::new("."));
                let said = match run(&program, tool.version_args(), dir, path) {
                    Ok(said) => said,
                    Err(why) => {
                        own = Own::Unknown(why);
                        continue;
                    }
                };
                if tool == Tool::Dotnet {
                    let sdks = said.lines().filter_map(|l| l.split_whitespace().next());
                    let sdks: Vec<_> = sdks.filter(|v| parts(v).is_some()).collect();
                    if sdks.is_empty() {
                        return Own::Missing;
                    }
                    return Own::Versions(sdks.into_iter().map(str::to_owned).collect());
                }
                return match version_in(&said) {
                    Some(version) => Own::Versions(vec![version]),
                    None => Own::Unknown("it answers without a version".to_owned()),
                };
            }
            let explains = |drive: &MissingDrive| match tool {
                Tool::Rust => drive.explains(crate::llm::policy::tools::RUST.name),
                _ => drive.explains_program(tool.program()),
            };
            match own {
                Own::Missing if drive.is_some_and(explains) => Own::Unmounted,
                own => own,
            }
        })
    }
}

/// Doctor's line on what a project folder asks of a tool, or on what wasn't read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProjectLine {
    /// Whether the machine's own version fits. None: it can't be told, or it is a note.
    pub fits: Option<bool>,
    /// `node <share>/<folder>`.
    pub what: String,
    pub detail: String,
}

/// A line for each tool each project folder of the folder shared as `share` asks for, as
/// `found` has them, with the file that asks and whether `machine`'s own version fits; after it
/// what disagrees in that folder, and last what wasn't read.
pub(crate) fn project_lines(
    share: &str,
    found: &Toolsets,
    machine: &mut Machine,
) -> Vec<ProjectLine> {
    let mut lines = Vec::new();
    for project in &found.folders {
        for (tool, choice) in &project.tools {
            let what = match project.folder.as_str() {
                "" => format!("{} {share}", tool.program()),
                folder => format!("{} {share}/{folder}", tool.program()),
            };
            let (ask, name) = (&choice.ask, tool.name());
            let (fits, own) = match machine.own(*tool) {
                Own::Missing => {
                    // What can't be told of a version (`lts/iron`, a URL) can't be told of none
                    // either, and .NET Framework's targets (`net48`) ask for no SDK.
                    let needed = ask.said == Said::Nothing || ask.fits("0").is_some();
                    let fits = needed.then_some(false);
                    (fits, format!("this machine has no {name} on PATH"))
                }
                Own::Unmounted => (
                    None,
                    format!("this machine's {name} is on a drive that isn't mounted"),
                ),
                Own::Unknown(why) => (
                    None,
                    format!("this machine's {name} doesn't say its version: {why}"),
                ),
                Own::Versions(all) => {
                    let fit = |version: &&String| ask.fits(version) == Some(true);
                    let newest = all.iter().filter(fit).max_by_key(|v| parts(v));
                    let have = format!("this machine's {name} {}", all.join(", "));
                    if let Some(version) = newest {
                        (Some(true), format!("this machine's {name} {version} fits"))
                    } else if !matches!(ask.said, Said::Version(_)) {
                        (None, format!("this machine has {name} {}", all.join(", ")))
                    } else if all.iter().any(|version| ask.fits(version).is_none()) {
                        (None, format!("can't tell whether {have} fits"))
                    } else {
                        (Some(false), format!("{have} doesn't fit"))
                    }
                }
            };
            let detail = format!("{ask}; {own}");
            lines.push(ProjectLine { fits, what, detail });
            let notes = choice.notes(&project.folder).into_iter();
            lines.extend(notes.map(|detail| ProjectLine {
                fits: None,
                what: String::new(),
                detail,
            }));
        }
    }
    lines.extend(found.passed_over.iter().map(|passed| ProjectLine {
        fits: None,
        what: format!("versions {share}"),
        detail: passed.to_string(),
    }));
    lines
}

/// What peers learn of the tools `share`'s checks need, as `path` finds them (see
/// [`check_tools`]): each tool's version, what of the repository's it doesn't meet, its fix
/// and the checks that will fail. Never paths.
pub fn share_tools(share: &Share, path: &OsStr) -> Vec<ShareTool> {
    check_tools(&share.name, &share.path, &share.checks, path)
        .into_iter()
        .map(told)
        .collect()
}

/// What peers learn of one tool `doctor` checked (see [`share_tools`]).
pub(crate) fn told(check: ToolCheck) -> ShareTool {
    ShareTool {
        tool: check.tool.name().to_owned(),
        failing: if check.ok() {
            Vec::new()
        } else {
            check.checks.clone()
        },
        needs: check.unmet.as_ref().map(Wanted::describe),
        version: check.version,
        fix: check.fix,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::toolsets::{PassedOver, Why, resolve};

    /// Writes a fake program in `dir` for each of `tools` that says its text whatever it is
    /// asked: a shell script, or a .cmd file on Windows.
    fn write_fakes(dir: &Path, tools: &[(&str, &str)]) {
        std::fs::create_dir_all(dir).unwrap();
        for (name, says) in tools {
            let lines = says.lines().filter(|l| !l.is_empty());
            if cfg!(windows) {
                let echo: String = lines.map(|l| format!("echo {l}\r\n")).collect();
                let file = dir.join(format!("{name}.cmd"));
                std::fs::write(file, format!("@echo off\r\n{echo}")).unwrap();
            } else {
                let echo: String = lines.map(|l| format!("echo '{l}'\n")).collect();
                let file = dir.join(name);
                std::fs::write(&file, format!("#!/bin/sh\n{echo}")).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let runnable = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(&file, runnable).unwrap();
                }
            }
        }
    }

    /// A folder to use as PATH, with fake `tools`.
    pub(crate) fn fake_path(tools: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write_fakes(dir.path(), tools);
        dir
    }

    /// A repository with these files.
    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        dir
    }

    fn checks(commands: &[(&str, &str)]) -> BTreeMap<String, String> {
        commands
            .iter()
            .map(|(name, command)| (name.to_string(), command.to_string()))
            .collect()
    }

    /// Doctor's line `what` among `found`.
    fn line<'a>(found: &'a [ToolCheck], what: &str) -> &'a ToolCheck {
        found
            .iter()
            .find(|c| c.what == what)
            .unwrap_or_else(|| panic!("no {what} in {found:#?}"))
    }

    #[test]
    fn the_tools_a_check_needs_come_from_its_first_words_wrappers_and_make_targets() {
        use Tool::*;
        let app = repo(&[(
            "Makefile",
            "PY := python3\n\n.PHONY: all test lint\nall: build\n\ntest: build\n\
             \tgo test ./...\n\t@$(MAKE) lint\n\nbuild:\n\tpnpm build\n\nlint:\n\
             \t-gradle check \\\n\t  --quiet\n\ndocs:\n\tmvn site\n",
        )]);
        let needs = |command: &str| -> Vec<Tool> {
            let needs = check_needs(app.path(), &checks(&[("c", command)]));
            needs.tools.into_keys().collect()
        };
        assert_eq!(needs("npm ci && npm test"), [Node, Npm]);
        assert_eq!(needs("CI=1 npx --yes eslint ."), [Node, Npm]);
        assert_eq!(needs("yarn install --immutable; yarn test"), [Node, Yarn]);
        assert_eq!(needs("bash -c \"pnpm lint\""), [Node, Pnpm]);
        assert_eq!(needs("uv run pytest"), [Python, Uv]);
        assert_eq!(needs("pytest -q"), [Python, Pytest]);
        assert_eq!(needs("python3 -m unittest"), [Python]);
        assert_eq!(needs("go vet ./... && go test ./..."), [Go]);
        assert_eq!(needs("dotnet test --nologo"), [Dotnet]);
        assert_eq!(needs("./mvnw -B verify"), [Java]);
        assert_eq!(needs("mvn -q test"), [Java, Maven]);
        assert_eq!(needs("gradlew.bat check"), [Java]);
        assert_eq!(needs("gradle build"), [Java, Gradle]);
        assert!(
            needs("cargo test --locked").is_empty(),
            "Rust's check covers Cargo"
        );
        // make: what its targets and their prerequisites run, the first target by default.
        assert_eq!(needs("make test"), [Node, Pnpm, Go, Java, Gradle, Make]);
        assert_eq!(needs("make"), [Node, Pnpm, Make]);
        assert_eq!(needs("make -j4 docs"), [Java, Maven, Make]);

        let by = check_needs(
            app.path(),
            &checks(&[
                ("lint", "npx eslint ."),
                ("test", "python -m pytest && npm test"),
            ]),
        );
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(by.tools[&Node], names(&["lint", "test"]));
        assert_eq!(by.tools[&Python], names(&["test"]));
        assert_eq!(by.python.as_deref(), Some("python"));
    }

    #[test]
    fn the_versions_a_repository_asks_for_are_read_from_its_files_and_compared() {
        let app = repo(&[
            (
                "package.json",
                r#"{"name": "web", "engines": {"node": ">= 18.17 < 21", "pnpm": "^8"}}"#,
            ),
            (".nvmrc", "lts/iron\n"),
            (
                "pyproject.toml",
                "[tool.ruff]\nline-length = 100\n\n[project]\nname = \"svc\"\n\
                 requires-python = \"~=3.11\" # supported\n",
            ),
            (".python-version", "# pyenv\n3.11.9\n"),
            (
                "go.mod",
                "module example.com/app\n\ngo 1.22.0 // at least\n\ntoolchain go1.22.5\n",
            ),
            (
                "global.json",
                r#"{"sdk": {"version": "8.0.100", "rollForward": "latestFeature"}}"#,
            ),
        ]);
        let asked = |tool| -> Vec<String> {
            wanted(app.path(), tool)
                .iter()
                .map(Wanted::describe)
                .collect()
        };
        assert_eq!(
            asked(Tool::Node),
            ["engines.node >= 18.17 < 21", ".nvmrc lts/iron"]
        );
        assert_eq!(asked(Tool::Pnpm), ["engines.pnpm ^8"]);
        assert_eq!(
            asked(Tool::Python),
            ["requires-python ~=3.11", ".python-version 3.11.9"]
        );
        assert_eq!(asked(Tool::Go), ["go.mod's go 1.22.0"]);
        assert_eq!(asked(Tool::Dotnet), ["global.json's SDK 8.0.100"]);
        assert_eq!(
            wanted(app.path(), Tool::Dotnet)[0].allows("8.0.204"),
            Some(true),
            "latestFeature"
        );

        let cases = [
            ("engines.node", ">= 18.17 < 21", "20.11.1", Some(true)),
            ("engines.node", ">= 18.17 < 21", "21.0.0", Some(false)),
            ("engines.node", "^18.17.0 || >=20", "18.16.1", Some(false)),
            ("engines.node", "^18.17.0 || >=20", "22.1.0", Some(true)),
            ("engines.node", "18 - 20", "20.9.0", Some(true)),
            ("engines.node", "20.x", "21.1.0", Some(false)),
            ("engines.node", "~20.10", "20.11.0", Some(false)),
            ("engines.node", "*", "4.0.0", Some(true)),
            ("engines.node", "latest", "22.0.0", None),
            (".nvmrc", "lts/iron", "20.11.1", None),
            (".nvmrc", "v20", "20.11.1", Some(true)),
            ("requires-python", "~=3.11", "3.13.0", Some(true)),
            ("requires-python", ">=3.10,<3.12", "3.12.1", Some(false)),
            ("requires-python", "==3.11.*", "3.11.9", Some(true)),
            ("requires-python", "!=3.11.*,>=3.10", "3.11.2", Some(false)),
            (".python-version", "3.12", "3.11.9", Some(false)),
            ("go.mod", "1.22.0", "1.21.13", Some(false)),
        ];
        for (from, version, have, allowed) in cases {
            let wanted = Wanted::new(from, version);
            assert_eq!(
                wanted.allows(have),
                allowed,
                "{have} against {from} {version}"
            );
        }
        let sdk_allows = |have: &str, roll_forward: &str| {
            let wanted = Wanted {
                roll_forward: Some(roll_forward.to_owned()),
                ..Wanted::new("global.json", "8.0.100")
            };
            wanted.allows(have).unwrap()
        };
        assert!(sdk_allows("8.0.105", "latestPatch"));
        assert!(!sdk_allows("8.0.204", "latestPatch"));
        assert!(!sdk_allows("9.0.100", "latestMinor"));
        assert!(sdk_allows("9.0.100", "latestMajor"));
    }

    #[test]
    fn doctor_names_a_missing_package_manager_and_how_to_get_it() {
        let path = fake_path(&[("node", "v20.11.1")]);
        let app = repo(&[(
            "package.json",
            r#"{"name": "web", "engines": {"node": ">=18"}}"#,
        )]);
        let test = checks(&[("test", "pnpm install --frozen-lockfile && pnpm test")]);
        let found = check_tools("web", app.path(), &test, path.path().as_os_str());
        let lines: Vec<&str> = found.iter().map(|c| c.what.as_str()).collect();
        assert_eq!(lines, ["node web", "pnpm web"]);
        let node = line(&found, "node web");
        assert!(node.ok(), "{node:#?}");
        assert_eq!(node.version.as_deref(), Some("20.11.1"));
        assert_eq!(node.detail(), "Node 20.11.1 meets engines.node >=18");
        let pnpm = line(&found, "pnpm web");
        assert!(!pnpm.ok());
        assert_eq!(pnpm.version, None);
        assert_eq!(
            pnpm.problems,
            [
                "pnpm isn't installed (not on PATH) and the test check needs it; fix: corepack \
                 enable pnpm (it comes with Node.js), or npm install -g pnpm"
            ]
        );
    }

    #[test]
    fn doctor_says_a_node_older_than_engines_and_how_to_update_it() {
        let path = fake_path(&[("node", "v18.17.0"), ("npm", "9.6.7")]);
        let app = repo(&[
            (
                "package.json",
                r#"{"engines": {"node": "^20.10.0 || >=22"}}"#,
            ),
            (".nvmrc", "20\n"),
        ]);
        let commands = checks(&[("lint", "npx eslint ."), ("test", "npm test")]);
        let found = check_tools("web", app.path(), &commands, path.path().as_os_str());
        let node = line(&found, "node web");
        assert_eq!(node.checks, ["lint", "test"]);
        assert_eq!(node.version.as_deref(), Some("18.17.0"));
        assert_eq!(
            node.problems,
            [
                "Node 18.17.0 is older than engines.node ^20.10.0 || >=22; fix: install Node \
                 20.10 or later (nvm install 20.10, or https://nodejs.org)",
                "Node 18.17.0 doesn't match .nvmrc 20; fix: install Node 20 (nvm install 20, or \
                 https://nodejs.org)",
            ]
        );
        assert_eq!(
            node.unmet.as_ref().map(Wanted::describe).as_deref(),
            Some("engines.node ^20.10.0 || >=22")
        );
        let npm = line(&found, "npm web");
        assert!(npm.ok());
        assert_eq!(npm.detail(), "npm 9.6.7");
    }

    /// What peers learn of a folder's tools: each one's version, what of the repository's it
    /// doesn't meet, its fix and the checks that will fail; a tool that is fine tells only its
    /// version, nothing names a path, and a folder whose checks need none of them tells none.
    #[test]
    fn peers_learn_each_tools_version_fix_and_failing_checks_without_paths() {
        let path = fake_path(&[("node", "v18.17.0"), ("npm", "9.6.7")]);
        let app = repo(&[("package.json", r#"{"engines": {"node": ">=20"}}"#)]);
        let share = Share {
            name: "web".into(),
            path: app.path().to_path_buf(),
            max_access: crate::llm::Access::Full,
            checks: checks(&[("lint", "npm run lint"), ("test", "pnpm test")]),
            worktrees: false,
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
        };
        let told = share_tools(&share, path.path().as_os_str());
        assert_eq!(
            told,
            [
                ShareTool {
                    tool: "Node".into(),
                    version: Some("18.17.0".into()),
                    needs: Some("engines.node >=20".into()),
                    fix: Some(
                        "install Node 20 or later (nvm install 20, or https://nodejs.org)".into()
                    ),
                    failing: vec!["lint".into(), "test".into()],
                },
                ShareTool {
                    tool: "npm".into(),
                    version: Some("9.6.7".into()),
                    ..ShareTool::default()
                },
                ShareTool {
                    tool: "pnpm".into(),
                    fix: Some(
                        "corepack enable pnpm (it comes with Node.js), or npm install -g pnpm"
                            .into()
                    ),
                    failing: vec!["test".into()],
                    ..ShareTool::default()
                },
            ]
        );
        let json = serde_json::to_string(&told).unwrap();
        for dir in [path.path(), app.path()] {
            let name = dir.file_name().unwrap().to_string_lossy();
            assert!(!json.contains(&*name), "{json}");
        }

        let cargo = Share {
            checks: checks(&[("test", "cargo test --locked")]),
            ..share
        };
        assert!(share_tools(&cargo, path.path().as_os_str()).is_empty());
    }

    #[test]
    fn doctor_says_a_python_below_requires_python_and_how_to_get_one() {
        let path = fake_path(&[("python", "Python 3.10.12"), ("pytest", "pytest 8.2.0")]);
        let app = repo(&[(
            "pyproject.toml",
            "[project]\nname = \"svc\"\nrequires-python = \">=3.12\"\n",
        )]);
        let test = checks(&[("test", "python -m pytest -q")]);
        let found = check_tools("svc", app.path(), &test, path.path().as_os_str());
        let [python] = &found[..] else {
            panic!("{found:#?}")
        };
        assert_eq!(python.what, "python svc");
        assert_eq!(
            python.problems,
            [
                "Python 3.10.12 is older than requires-python >=3.12; fix: install Python 3.12 \
                 or later (https://www.python.org/downloads/, pyenv install 3.12 or uv python \
                 install 3.12)"
            ]
        );

        // The folder's virtual environment has its own Python, and its pytest.
        let venv = app.path().join(".venv");
        write_fakes(
            &venv.join(if cfg!(windows) { "Scripts" } else { "bin" }),
            &[("python", "Python 3.12.4"), ("pytest", "pytest 8.3.1")],
        );
        std::fs::write(venv.join("pyvenv.cfg"), "version = 3.12.4\n").unwrap();
        let tests = checks(&[("test", "pytest -q")]);
        let found = check_tools("svc", app.path(), &tests, path.path().as_os_str());
        let details: Vec<String> = found.iter().map(ToolCheck::detail).collect();
        assert!(found.iter().all(ToolCheck::ok), "{found:#?}");
        assert_eq!(
            details,
            [
                "Python 3.12.4 in .venv meets requires-python >=3.12",
                "pytest 8.3.1 in .venv"
            ]
        );
    }

    #[test]
    fn a_prerelease_is_not_its_release() {
        let sdk = |version: &str, roll_forward: &str, have: &str| {
            let wanted = Wanted {
                roll_forward: Some(roll_forward.to_owned()),
                ..Wanted::new("global.json", version)
            };
            wanted.allows(have).unwrap()
        };
        let preview = "9.0.100-preview.1";
        for (version, roll_forward, have, fits) in [
            (preview, "disable", "9.0.100-preview.1", true),
            (preview, "disable", "9.0.100-preview.2", false),
            (preview, "disable", "9.0.100", false),
            (preview, "latestPatch", "9.0.100", true),
            ("9.0.100-rc.2", "latestPatch", "9.0.100-rc.1", false),
            ("9.0.100-rc.2", "latestPatch", "9.0.100-rc.10", true),
            ("9.0.100", "disable", preview, false),
            ("9.0.100", "latestPatch", preview, false),
            ("9.0.100", "latestPatch", "9.0.101", true),
        ] {
            let case = format!("{version} {roll_forward} and {have}");
            assert_eq!(sdk(version, roll_forward, have), fits, "{case}");
        }
        let between = ">=22.0.0-rc.1 <22.0.0-rc.3";
        let before = ">=22.0.0-rc.1 <22.0.0";
        let either = "22.0.0-rc.1 || 22.0.0-rc.3 || 22.0.0";
        let but_rc3 = ">=3.13.0rc1,!=3.13.0rc3";
        for (from, version, have, fits) in [
            ("packageManager", "10.0.0-rc.1", "10.0.0", false),
            ("packageManager", "10.0.0-rc.1", "10.0.0-rc.1", true),
            ("packageManager", "10.0.0", "10.0.0-rc.1", false),
            ("engines.node", ">=22.0.0-rc.2", "22.0.0-rc.1", false),
            ("engines.node", ">=22.0.0-rc.2", "22.0.0", true),
            ("engines.node", ">=22.0.0", "22.0.0-rc.1", false),
            ("engines.node", ">=20.x", "20.0.0", true),
            // Each bound has a prerelease of its own.
            ("engines.node", between, "22.0.0-rc.0", false),
            ("engines.node", between, "22.0.0-rc.1", true),
            ("engines.node", between, "22.0.0-rc.2", true),
            ("engines.node", between, "22.0.0-rc.3", false),
            ("engines.node", between, "22.0.0", false),
            ("engines.node", before, "22.0.0-rc.2", true),
            ("engines.node", before, "22.0.0", false),
            ("engines.node", either, "22.0.0-rc.1", true),
            ("engines.node", either, "22.0.0-rc.2", false),
            ("engines.node", either, "22.0.0", true),
            (".python-version", "3.13.0", "3.13.0rc1", false),
            ("requires-python", but_rc3, "3.13.0rc2", true),
            ("requires-python", but_rc3, "3.13.0rc3", false),
            ("requires-python", but_rc3, "3.13.0", true),
            ("requires-python", "!=3.13.0", "3.13.0rc1", true),
            ("requires-python", ">=3.13.0rc2", "3.13.0rc1", false),
            ("requires-python", ">=3.13.0rc2", "3.13.0rc10", true),
            ("requires-python", "<3.13.0rc3", "3.13.0rc2", true),
            ("requires-python", "<3.13.0rc3", "3.13.0", false),
            ("requires-python", "<3.13.0", "3.13.0rc1", false),
            ("requires-python", ">=3.13.0a1", "3.13.0a1.dev1", false),
            ("requires-python", ">=3.13.0b1", "3.13.0a2", false),
            ("requires-python", "==3.13.0c1", "3.13.0rc1", true),
            ("requires-python", ">=3.13", "3.13.0rc1", true),
            // What follows these numbers is no prerelease, and a minimum takes one.
            (".java-version", "21.0.2-tem", "21.0.2", true),
            ("rust-version", "1.92", "1.92.0-nightly", true),
        ] {
            let said = Wanted::new(from, version).allows(have);
            assert_eq!(said, Some(fits), "{from} {version} and {have}");
        }
    }

    /// Node is in the first folder of the PATH and runs a program in the second.
    #[test]
    fn a_tool_on_a_relative_path_says_its_version() {
        std::fs::create_dir_all("target").unwrap();
        let home = tempfile::tempdir_in("target").unwrap();
        let here = std::env::current_dir().unwrap();
        let home = home.path().strip_prefix(&here).unwrap_or(home.path());
        assert!(home.is_relative(), "{home:?}");
        let (bin, more) = (home.join("bin"), home.join("more"));
        write_fakes(&bin, &[("node", "")]);
        write_fakes(&more, &[("say", "v20.11.1")]);
        let (node, calls) = if cfg!(windows) {
            ("node.cmd", "@call say\r\n")
        } else {
            ("node", "#!/bin/sh\nsay\n")
        };
        std::fs::write(bin.join(node), calls).unwrap();
        let path = std::env::join_paths([bin, more]).unwrap();
        let app = repo(&[(".nvmrc", "20\n")]);
        // An empty folder at the end is this one on Unix, and has to stay it in another folder.
        let mut ends_empty = path.clone();
        ends_empty.push(if cfg!(windows) { ";" } else { ":" });
        for path in [&path, &ends_empty] {
            let machine = &mut Machine::new(path, None);
            let lines = project_lines("app", &resolve(app.path()), machine);
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].fits, Some(true), "{lines:?}");
        }
        let last = absolute_path(&ends_empty).unwrap();
        let last = std::env::split_paths(&last).last().unwrap();
        let empty = if cfg!(windows) { PathBuf::new() } else { here };
        assert_eq!(last, empty);
    }

    #[test]
    fn a_missing_tool_is_a_miss_only_where_the_file_says_a_version_or_a_manager() {
        let path = fake_path(&[]);
        let fits = |file: &str, text: &str| {
            let found = resolve(repo(&[(file, text)]).path());
            let machine = &mut Machine::new(path.path().as_os_str(), None);
            let lines = project_lines("app", &found, machine);
            assert_eq!(lines.len(), 1, "{file}: {lines:?}");
            let missing = lines[0].detail.contains("this machine has no ");
            assert!(missing, "{lines:?}");
            lines[0].fits
        };
        let url = r#"{"packageManager": "pnpm@https://example.com/pnpm.tgz"}"#;
        let project = "<Project><TargetFramework>$(Framework)</TargetFramework></Project>";
        assert_eq!(fits(".nvmrc", "lts/iron\n"), None);
        assert_eq!(fits("package.json", url), None);
        assert_eq!(fits("A.csproj", project), None);
        assert_eq!(fits(".nvmrc", "20\n"), Some(false));
        let named = r#"{"packageManager": "pnpm"}"#;
        assert_eq!(fits("package.json", named), Some(false));
    }

    /// What can't be compared is neither a fit nor a misfit, any SDK that fits will do, a
    /// folder below doesn't repeat a disagreement, and what wasn't read is said last.
    #[test]
    fn doctor_keeps_unknown_versions_unknown_and_says_what_it_didnt_read() {
        let path = fake_path(&[
            ("dotnet", "8.0.100 [/sdk]\n8.0.110 [/sdk]\n9.0.200 [/sdk]"),
            ("node", "v20.11.1"),
            ("pnpm", "9.1.0"),
            ("python", "no number here"),
            ("python3", "no number here"),
        ]);
        let app = repo(&[
            (".nvmrc", "lts/iron"),
            (".python-version", "3.12"),
            ("global.json", r#"{"sdk": {"version": "8.0.100"}}"#),
            ("go.mod", "module app\ngo 1.22\n"),
            ("package.json", r#"{"packageManager": "pnpm"}"#),
            (
                "pyproject.toml",
                "[project]\nrequires-python = \">=3.13\"\n",
            ),
        ]);
        let below = app.path().join("docs");
        std::fs::create_dir(&below).unwrap();
        std::fs::write(below.join("requirements.txt"), "").unwrap();
        std::fs::write(below.join("package.json"), "{").unwrap();
        let mut found = resolve(app.path());
        found.passed_over.push(PassedOver {
            path: "z".into(),
            why: Why::TooManyFolders,
        });
        let machine = &mut Machine::new(path.path().as_os_str(), None);
        let lines = project_lines("app", &found, machine);
        let said = |fits: Option<bool>, what: &str, detail: &str| ProjectLine {
            fits,
            what: what.to_owned(),
            detail: detail.to_owned(),
        };
        let asked = |folder: &str| {
            [
                (
                    None,
                    "node",
                    ".nvmrc says lts/iron; can't tell whether this machine's Node 20.11.1 fits",
                ),
                (
                    None,
                    "pnpm",
                    "package.json (packageManager) is pnpm's; this machine has pnpm 9.1.0",
                ),
                (
                    None,
                    "python",
                    ".python-version says 3.12; this machine's Python doesn't say its version: \
                     it answers without a version",
                ),
                (
                    Some(false),
                    "go",
                    "go.mod says 1.22; this machine has no Go on PATH",
                ),
                (
                    Some(true),
                    "dotnet",
                    "global.json says 8.0.100; this machine's .NET SDK 8.0.110 fits",
                ),
            ]
            .map(|(fits, tool, detail)| said(fits, &format!("{tool} app{folder}"), detail))
        };
        let mut want = Vec::from(asked(""));
        want.insert(
            3,
            said(
                None,
                "",
                ".python-version says 3.12, pyproject.toml (requires-python) says >=3.13; the \
                 first counts",
            ),
        );
        want.extend(asked("/docs"));
        want.extend([
            said(
                None,
                "versions app",
                "docs/package.json can't be read: it isn't valid JSON",
            ),
            said(
                None,
                "versions app",
                "over 200 project folders: z and those after it weren't looked at",
            ),
        ]);
        assert_eq!(lines, want);

        // Without an SDK, only what asks for one is missing it.
        let none = tempfile::tempdir().unwrap();
        for (target, fits) in [
            ("net48", None),
            ("$(Framework)", None),
            ("net48;net8.0", Some(false)),
        ] {
            let text = format!("<TargetFrameworks>{target}</TargetFrameworks>");
            let found = resolve(repo(&[("A.csproj", &text)]).path());
            let machine = &mut Machine::new(none.path().as_os_str(), None);
            let lines = project_lines("app", &found, machine);
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].fits, fits, "{target}");
        }
    }

    #[test]
    fn doctor_names_a_missing_dotnet_sdk_and_how_to_install_it() {
        let app = repo(&[("global.json", r#"{ "sdk": { "version": "8.0.100" } }"#)]);
        let test = checks(&[("test", "dotnet test --nologo")]);
        let empty = fake_path(&[]);
        let found = check_tools("api", app.path(), &test, empty.path().as_os_str());
        let [dotnet] = &found[..] else {
            panic!("{found:#?}")
        };
        assert_eq!(dotnet.what, "dotnet api");
        assert_eq!(
            dotnet.problems,
            [
                ".NET SDK isn't installed (not on PATH) and the test check needs it; fix: \
                 install the .NET SDK 8.0.100 (https://dotnet.microsoft.com/download)"
            ]
        );

        // dotnet is there, without the SDK global.json asks for (8.0.3xx isn't its band).
        let older = fake_path(&[(
            "dotnet",
            "6.0.400 [/usr/share/dotnet/sdk]\n8.0.300 [/usr/share/dotnet/sdk]",
        )]);
        let found = check_tools("api", app.path(), &test, older.path().as_os_str());
        let [dotnet] = &found[..] else {
            panic!("{found:#?}")
        };
        assert_eq!(
            dotnet.problems,
            [
                "the .NET SDK 8.0.100 that global.json asks for isn't installed (it has 6.0.400, \
                 8.0.300); fix: install the .NET SDK 8.0.100 \
                 (https://dotnet.microsoft.com/download)"
            ]
        );
        assert_eq!(dotnet.version.as_deref(), Some("8.0.300"));

        // Only a runtime: dotnet lists no SDK.
        let runtime = fake_path(&[("dotnet", "")]);
        let found = check_tools("api", app.path(), &test, runtime.path().as_os_str());
        assert_eq!(
            found[0].problems,
            [
                "dotnet has no .NET SDK, only a runtime; fix: install the .NET SDK 8.0.100 \
                 (https://dotnet.microsoft.com/download)"
            ]
        );
    }
}
