//! Which versions of its tools each project folder of a repository asks for, and in which file
//! (issue #5035; the design is `docs/versions-per-project.md`, and its decision 1 has the order
//! of the files). [`resolve`] only reads: it starts no program, asks no server, runs nothing it
//! finds and follows no link. A range stays a range: no exact version is chosen here.
//! What git ignores is told from the checkout's own ignore files, as git isn't started; a
//! tracked file that they name is passed over too.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::Path;
use std::rc::Rc;

use regex::RegexSet;
use serde_json::Value;

use crate::check_tools::{Tool, Wanted, engines, global_sdk, go_directive, version_file};

mod folder;
mod toml;
use folder::{Folder, Kind};
use toml::Table;

/// The most project folders, the most levels below the top, and the largest file read.
const MAX_FOLDERS: usize = 200;
const MAX_LEVELS: usize = 8;
const MAX_FILE: u64 = 256 * 1024;
/// The longest version or range taken from a file.
const MAX_VERSION: usize = 200;

const PASSED: [&str; 5] = [".git", "node_modules", ".venv", "target", "vendor"];

/// The files with a fixed name that make a folder a project folder.
const FILES: [&str; 16] = [
    ".java-version",
    ".node-version",
    ".nvmrc",
    ".python-version",
    ".tool-versions",
    "Cargo.toml",
    "Directory.Build.props",
    "global.json",
    "go.mod",
    "go.work",
    "mise.toml",
    "package.json",
    "pom.xml",
    "pyproject.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// The lockfiles that name a package manager where nothing else does.
const LOCKFILES: [(&str, Tool); 4] = [
    ("package-lock.json", Tool::Npm),
    ("npm-shrinkwrap.json", Tool::Npm),
    ("pnpm-lock.yaml", Tool::Pnpm),
    ("yarn.lock", Tool::Yarn),
];

const MANAGERS: [Tool; 3] = [Tool::Npm, Tool::Pnpm, Tool::Yarn];

/// What the project folders of a checkout ask for.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Toolsets {
    /// The project folders, those nearest the top first.
    pub folders: Vec<Project>,
    /// What wasn't read, and why: a limit, a link or a broken file.
    pub passed_over: Vec<PassedOver>,
}

/// A project folder, with what it asks for itself or a folder above it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Its path in the checkout, with `/`; empty for the top.
    pub folder: String,
    pub tools: BTreeMap<Tool, Choice>,
}

/// What counts for one tool in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub ask: Ask,
    /// Later sources in the same folder as `ask` that don't go with it, and the target
    /// frameworks below a global.json that its SDK doesn't build.
    pub disagree: Vec<Ask>,
}

/// What one file asks of one tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub tool: Tool,
    /// The file's path in the checkout, with `/`.
    pub file: String,
    /// What in it asks: `.nvmrc`, `engines.node`, `packageManager` (see [`Wanted::from`]).
    pub from: String,
    pub said: Said,
    /// The hash in `packageManager`, such as `sha512.77d0`.
    pub hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// A version or a range, as the file says it.
    Version(Wanted),
    /// What can't be told without running something (`$(Framework)`), or without asking a server
    /// (`latest`).
    Unknown(String),
    /// An address the package manager comes from. It may hold a password or a token, so it is
    /// never kept.
    Address,
    /// It names the package manager, without a version.
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassedOver {
    /// The path in the checkout, with `/`.
    pub path: String,
    pub why: Why,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// It is the first project folder past the most there may be.
    TooManyFolders,
    /// It is the first folder below the deepest level.
    TooDeep,
    TooLarge,
    Link,
    Unreadable(String),
}

impl fmt::Display for PassedOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = if self.path.is_empty() {
            "the top folder"
        } else {
            &self.path
        };
        match &self.why {
            Why::TooManyFolders => write!(
                f,
                "over {MAX_FOLDERS} project folders: {path} and those after it weren't looked at"
            ),
            Why::TooDeep => write!(
                f,
                "{path} is over {MAX_LEVELS} levels down: it and others as deep weren't looked at"
            ),
            Why::TooLarge => write!(
                f,
                "{path} is larger than {} KiB and wasn't read",
                MAX_FILE / 1024
            ),
            Why::Link => write!(f, "{path} is a link and wasn't followed"),
            Why::Unreadable(why) => write!(f, "{path} can't be read: {why}"),
        }
    }
}

impl Ask {
    /// Whether the tool's version `have` meets it. None: it asks for none, or it can't be told.
    pub fn fits(&self, have: &str) -> Option<bool> {
        let Said::Version(wanted) = &self.said else {
            return None;
        };
        self.numbered(wanted).allows(&self.number(have))
    }

    /// The `version` of its tool by the numbers that compare: Java 8 calls itself 1.8 too, and its
    /// update 392 `1.8.0_392`, of which `-b08` is only the build.
    fn number(&self, version: &str) -> String {
        if self.tool != Tool::Java {
            return version.to_owned();
        }
        let version = version.strip_prefix("1.").unwrap_or(version);
        let build = version.find("-b").filter(|at| {
            let after = &version[at + 2..];
            after.starts_with(|c: char| c.is_ascii_digit())
        });
        version[..build.unwrap_or(version.len())].replace('_', ".")
    }

    fn numbered(&self, wanted: &Wanted) -> Wanted {
        Wanted {
            version: self.number(&wanted.version),
            ..wanted.clone()
        }
    }

    /// Whether it says which package manager the folder uses, not only what one must meet.
    fn names_manager(&self) -> bool {
        self.said == Said::Nothing || self.from.ends_with("packageManager")
    }

    /// Whether `other` goes with it as far as can be told: nothing is said against `stable` and a
    /// crate's minimum, or `lts/iron` and a range.
    fn goes_with(&self, other: &Self) -> bool {
        self.tool == other.tool
            && match (&self.said, &other.said) {
                (Said::Version(mine), Said::Version(theirs)) => {
                    self.numbered(mine).agrees(&other.numbered(theirs)) != Some(false)
                }
                _ => true,
            }
    }
}

/// `web/.nvmrc says 18`, `web/package.json (engines.node) says >=20`.
impl fmt::Display for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.file)?;
        if !self.file.ends_with(&self.from) {
            write!(f, " ({})", self.from)?;
        }
        match &self.said {
            Said::Version(wanted) if self.from.ends_with("packageManager") => {
                write!(f, " says {} {}", self.tool.name(), wanted.version)
            }
            Said::Version(wanted) => write!(f, " says {}", wanted.version),
            Said::Unknown(said) => write!(f, " says {said}, which isn't known"),
            Said::Address => {
                let name = self.tool.name();
                write!(f, " asks for {name} from a URL, which isn't shown")
            }
            Said::Nothing => write!(f, " is {}'s", self.tool.name()),
        }
    }
}

impl Choice {
    /// A sentence for each source in `folder` that disagrees, with both files' names. The
    /// folders below that take the same file's word don't repeat it.
    pub fn notes(&self, folder: &str) -> Vec<String> {
        let here = |other: &&Ask| other.file.rsplit_once('/').map_or("", |(at, _)| at) == folder;
        let note = |other| format!("{}, {other}; the first counts", self.ask);
        self.disagree.iter().filter(here).map(note).collect()
    }
}

/// What each project folder of `checkout` asks of each tool: what its own files say, else
/// those of the nearest folder above it that says anything of the tool.
pub fn resolve(checkout: &Path) -> Toolsets {
    search(checkout, |_| ())
}

/// [`resolve`], which calls `listed` with each folder once what is in it is known and before any
/// of that is opened.
fn search(checkout: &Path, mut listed: impl FnMut(&str)) -> Toolsets {
    let mut found = Toolsets::default();
    let root = match checkout.canonicalize() {
        Ok(root) => Folder::open(&root),
        Err(error) => Err(Why::Unreadable(error.to_string())),
    };
    let root = match root {
        Ok(root) => root,
        Err(why) => {
            found.pass("", why);
            return found;
        }
    };
    let mut ignores = Vec::new();
    if let Ok(info) = root.below(".git/info")
        && let Ok(entries) = info.entries()
        && let Some(Kind::File | Kind::Link) = entries.get("exclude")
    {
        found.ignore(&info, "exclude", ".git/info", "", &mut ignores);
    }
    let mut too_deep = false;
    let mut queue = VecDeque::from([(String::new(), 0, ignores)]);
    while let Some((folder, level, mut ignores)) = queue.pop_front() {
        // Opened only now, from the top down: the queue may be longer than the number of files a
        // process may have open.
        let opened = root.below(&folder).and_then(|dir| {
            let entries = dir.entries()?;
            Ok((dir, entries))
        });
        let (dir, entries) = match opened {
            Ok(opened) => opened,
            Err(why) => {
                found.pass(&folder, why);
                continue;
            }
        };
        listed(&folder);
        if entries.get(".gitignore") == Some(&Kind::File) {
            found.ignore(&dir, ".gitignore", &folder, &folder, &mut ignores);
        }
        let mut names = BTreeSet::new();
        for (name, kind) in entries {
            let path = path_in(&folder, &name);
            let is_dir = kind == Kind::Folder;
            let wanted = if is_dir {
                !PASSED.contains(&name.as_str())
            } else {
                makes_project(&name) || LOCKFILES.iter().any(|(file, _)| *file == name)
            };
            if !wanted || ignored(&ignores, &path, is_dir) {
                continue;
            }
            if name.contains(|c| c == '\u{FFFD}' || !shown(c)) {
                let why = "its name has characters that can't be shown";
                found.pass(
                    &path.escape_debug().to_string(),
                    Why::Unreadable(why.into()),
                );
                continue;
            }
            match kind {
                Kind::Folder if level < MAX_LEVELS => {
                    queue.push_back((path, level + 1, ignores.clone()));
                }
                Kind::Folder if !too_deep => {
                    too_deep = true;
                    found.pass(&path, Why::TooDeep);
                }
                Kind::Folder => {}
                Kind::Link => found.pass(&path, Why::Link),
                Kind::File => {
                    names.insert(name);
                }
            }
        }
        if !names.iter().any(|name| makes_project(name)) {
            continue;
        }
        if found.folders.len() == MAX_FOLDERS {
            found.pass(&folder, Why::TooManyFolders);
            break;
        }
        let mut reading = Reading {
            dir: &dir,
            folder: &folder,
            names,
            asks: Vec::new(),
            found: &mut found,
        };
        reading.read();
        let mut tools = settle(reading.asks);
        if let Some(above) = found.above(&folder) {
            inherit(&mut tools, &above.tools);
        }
        found.folders.push(Project { folder, tools });
    }
    found
}

impl Toolsets {
    fn pass(&mut self, path: &str, why: Why) {
        self.passed_over.push(PassedOver {
            path: path.to_owned(),
            why,
        });
    }

    /// The nearest project folder above `folder`.
    fn above(&self, folder: &str) -> Option<&Project> {
        let mut above = folder;
        while !above.is_empty() {
            above = above.rsplit_once('/').map_or("", |(above, _)| above);
            if let Some(project) = self.folders.iter().find(|p| p.folder == above) {
                return Some(project);
            }
        }
        None
    }

    /// Adds the rules of the file `name` in `dir`, whose path is `folder`, for what is in `base`.
    fn ignore(
        &mut self,
        dir: &Folder,
        name: &str,
        folder: &str,
        base: &str,
        ignores: &mut Vec<Rc<Ignore>>,
    ) {
        let ignore = dir.text(name).and_then(|text| {
            Ignore::of(base, &text).ok_or(Why::Unreadable("it has too many rules".to_owned()))
        });
        match ignore {
            Ok(ignore) => ignores.push(Rc::new(ignore)),
            Err(why) => self.pass(&path_in(folder, name), why),
        }
    }
}

/// Adds to a folder's own `tools` what the folder above it has of the others.
fn inherit(tools: &mut BTreeMap<Tool, Choice>, above: &BTreeMap<Tool, Choice>) {
    let manages = tools.values().any(|own| own.ask.names_manager());
    for (tool, choice) in above {
        // A folder that names its package manager doesn't use the one above too.
        if manages && MANAGERS.contains(tool) {
            continue;
        }
        // A target framework counts only where no global.json does, as `dotnet` itself has it.
        let global = |ask: &Ask| ask.from == "global.json";
        let own = tools.get(tool);
        if own.is_none_or(|own| global(&choice.ask) && !global(&own.ask)) {
            let mut choice = choice.clone();
            if let Some(own) = tools.remove(tool)
                && !choice.ask.goes_with(&own.ask)
            {
                choice.disagree.push(own.ask);
            }
            tools.insert(*tool, choice);
        }
    }
}

/// The first of `asks` for each tool, with those after it that don't go with it. Of the package
/// managers only the named one counts, where one is.
fn settle(asks: Vec<Ask>) -> BTreeMap<Tool, Choice> {
    let manager = asks.iter().find(|ask| ask.names_manager());
    let manager = manager.map(|ask| ask.tool);
    let mut tools: BTreeMap<Tool, Choice> = BTreeMap::new();
    for ask in asks {
        let tool = match manager {
            Some(manager) if manager != ask.tool && MANAGERS.contains(&ask.tool) => {
                // A second one named is a disagreement; what one must meet that the folder
                // doesn't use (`engines.npm` beside pnpm) asks for nothing.
                if !ask.names_manager() {
                    continue;
                }
                manager
            }
            _ => ask.tool,
        };
        match tools.get_mut(&tool) {
            None => {
                let disagree = Vec::new();
                tools.insert(tool, Choice { ask, disagree });
            }
            Some(choice) if !choice.ask.goes_with(&ask) => choice.disagree.push(ask),
            Some(_) => {}
        }
    }
    tools
}

/// The path in the checkout of `name` in `folder`.
fn path_in(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

/// Whether a folder with the file `name` is a project folder.
fn makes_project(name: &str) -> bool {
    FILES.contains(&name)
        || (name.starts_with("requirements") && name.ends_with(".txt"))
        || name.ends_with(".csproj")
        || name.starts_with("build.gradle")
}

/// A project folder while its files are read.
struct Reading<'a> {
    dir: &'a Folder,
    folder: &'a str,
    /// Its files that may be read.
    names: BTreeSet<String>,
    asks: Vec<Ask>,
    found: &'a mut Toolsets,
}

impl Reading<'_> {
    /// Reads what the folder's files ask for, for each tool in the order of the design's
    /// decision 1.
    fn read(&mut self) {
        let package = self.parsed("package.json", "JSON", |text| {
            serde_json::from_str::<Value>(text).ok()
        });
        let package = package.unwrap_or_default();
        let tool_versions = self.text(".tool-versions").unwrap_or_default();
        let mise = self.toml("mise.toml");
        let pyproject = self.toml("pyproject.toml");

        for file in [".nvmrc", ".node-version"] {
            self.version_file(Tool::Node, file);
        }
        let runtimes = dev_engines(&package, "runtime");
        let node = runtimes.into_iter().find(|(name, _)| name == "node");
        let node = node.and_then(|(_, version)| version);
        self.ask(Tool::Node, "package.json", "devEngines.runtime", node);
        self.many_tools(Tool::Node, &["node", "nodejs"], &tool_versions, &mise);
        let node = engines(&package, "node");
        self.ask(Tool::Node, "package.json", "engines.node", node);

        self.managers(&package);

        self.version_file(Tool::Python, ".python-version");
        self.many_tools(Tool::Python, &["python"], &tool_versions, &mise);
        let python = pyproject.get(&["project", "requires-python"]);
        self.ask(Tool::Python, "pyproject.toml", "requires-python", python);

        self.dotnet();

        let rust = self.toml("rust-toolchain.toml");
        let channel = rust.get(&["toolchain", "channel"]);
        self.ask(
            Tool::Rust,
            "rust-toolchain.toml",
            "rust-toolchain.toml",
            channel,
        );
        // The older file has only the channel, or what the newer one has.
        let channel = self.parsed("rust-toolchain", "TOML", |text| {
            if text.contains('[') {
                Table::of(text).map(|rust| rust.get(&["toolchain", "channel"]))
            } else {
                Some(version_file(text))
            }
        });
        let channel = channel.flatten();
        self.ask(Tool::Rust, "rust-toolchain", "rust-toolchain", channel);
        let cargo = self.toml("Cargo.toml");
        let minimum = cargo
            .get(&["package", "rust-version"])
            .or_else(|| cargo.get(&["workspace", "package", "rust-version"]));
        self.ask(Tool::Rust, "Cargo.toml", "rust-version", minimum);

        for file in ["go.mod", "go.work"] {
            let text = self.text(file).unwrap_or_default();
            // `toolchain default` names none.
            let toolchain = go_directive(&text, "toolchain");
            let toolchain = toolchain.and_then(|name| Some(name.strip_prefix("go")?.to_owned()));
            if toolchain.is_some() {
                self.ask(Tool::Go, file, "toolchain", toolchain);
            } else {
                self.ask(Tool::Go, file, file, go_directive(&text, "go"));
            }
        }

        self.version_file(Tool::Java, ".java-version");
        self.many_tools(Tool::Java, &["java"], &tool_versions, &mise);
    }

    /// The text of the folder's file `name`. None, and said why, when it can't be read.
    fn text(&mut self, name: &str) -> Option<String> {
        if !self.names.contains(name) {
            return None;
        }
        match self.dir.text(name) {
            Ok(text) => Some(text),
            Err(why) => {
                self.found.pass(&self.path(name), why);
                None
            }
        }
    }

    /// The folder's file `name` as `parse` reads it. None, and said so, when it can't.
    fn parsed<T>(
        &mut self,
        name: &str,
        kind: &str,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> Option<T> {
        let text = self.text(name)?;
        let parsed = parse(&text);
        if parsed.is_none() {
            let why = Why::Unreadable(format!("it isn't valid {kind}"));
            self.found.pass(&self.path(name), why);
        }
        parsed
    }

    fn toml(&mut self, name: &str) -> Table {
        self.parsed(name, "TOML", Table::of).unwrap_or_default()
    }

    fn path(&self, name: &str) -> String {
        path_in(self.folder, name)
    }

    /// Takes what `from` in `file` says of `tool`, if it says anything.
    fn ask(&mut self, tool: Tool, file: &str, from: &str, said: Option<String>) {
        let Some(said) = said else { return };
        let said = said.trim();
        // No version has a `:`, but an address does, and that may hold a password.
        let odd = said.contains(|c| matches!(c, '\\' | ':') || !shown(c));
        if said.is_empty() || said.len() > MAX_VERSION || odd {
            let why = Why::Unreadable(format!("its {from} is no version"));
            self.found.pass(&self.path(file), why);
            return;
        }
        self.push(tool, file, from, Said::Version(Wanted::new(from, said)));
    }

    fn push(&mut self, tool: Tool, file: &str, from: &str, said: Said) -> &mut Ask {
        self.asks.push(Ask {
            tool,
            file: self.path(file),
            from: from.to_owned(),
            said,
            hash: None,
        });
        self.asks.last_mut().expect("one was just added")
    }

    fn version_file(&mut self, tool: Tool, file: &str) {
        let version = self.text(file).and_then(|text| version_file(&text));
        let version = version.map(|v| v.split(" #").next().unwrap_or_default().to_owned());
        self.ask(tool, file, file, version);
    }

    /// What `.tool-versions` and `mise.toml` say of `tool`, which they call one of `names`:
    /// plain versions only, never a template, an address, a path or a plugin's word.
    fn many_tools(&mut self, tool: Tool, names: &[&str], tool_versions: &str, mise: &Table) {
        let listed = tool_versions.lines().find_map(|line| {
            let mut words = line.split('#').next()?.split_whitespace();
            names.contains(&words.next()?).then(|| words.next())?
        });
        let listed = listed.map(str::to_owned).filter(|v| is_version(v));
        self.ask(tool, ".tool-versions", ".tool-versions", listed);
        let set = names.iter().find_map(|name| {
            mise.first(&["tools", name])
                .or_else(|| mise.first(&["tools", name, "version"]))
        });
        let set = set.filter(|v| is_version(v));
        self.ask(tool, "mise.toml", "mise.toml", set);
    }

    fn managers(&mut self, package: &Value) {
        const FILE: &str = "package.json";
        let manager = |name: &str| MANAGERS.into_iter().find(|tool| tool.program() == name);
        let before = self.asks.len();

        let named = package.get("packageManager").and_then(Value::as_str);
        let (name, version) =
            named.map_or(("", ""), |said| said.split_once('@').unwrap_or((said, "")));
        let named = manager(name);
        if let Some(tool) = named {
            let from = "packageManager";
            let (number, hash) = match version.split_once('+') {
                Some((number, hash)) => (number, Some(hash)),
                None => (version, None),
            };
            if version.is_empty() {
                self.push(tool, FILE, from, Said::Nothing);
            } else if is_version(number) && hash.is_none_or(is_hash) {
                let said = Said::Version(Wanted::new(from, number));
                self.push(tool, FILE, from, said).hash = hash.map(str::to_owned);
            } else {
                // It may choose a version, never where that comes from. Only a tag or a range is
                // shown: an address may hold a password or a token.
                let plain = |c: char| c.is_ascii_alphanumeric() || " .-_^~*<>=".contains(c);
                let said = if version.contains([':', '/']) {
                    Said::Address
                } else if version.chars().all(plain) {
                    Said::Unknown(version.chars().take(MAX_VERSION).collect())
                } else {
                    Said::Unknown("more than a version".to_owned())
                };
                self.push(tool, FILE, from, said);
            }
        }

        // A list is a choice: the one that is named above, else its first.
        let listed: Vec<(Tool, Option<String>)> = dev_engines(package, "packageManager")
            .into_iter()
            .filter_map(|(name, version)| Some((manager(&name)?, version)))
            .collect();
        let same = listed.iter().find(|(tool, _)| Some(*tool) == named);
        if let Some((tool, version)) = same.or(listed.first()).cloned() {
            let from = "devEngines.packageManager";
            if version.is_some() {
                self.ask(tool, FILE, from, version);
            } else {
                self.push(tool, FILE, from, Said::Nothing);
            }
        }

        for tool in MANAGERS {
            let key = tool.program();
            let range = engines(package, key);
            self.ask(tool, FILE, &format!("engines.{key}"), range);
        }
        if self.asks.len() == before {
            for (file, tool) in LOCKFILES {
                if self.names.contains(file) {
                    self.push(tool, file, file, Said::Nothing);
                }
            }
        }
    }

    fn dotnet(&mut self) {
        let global = self.parsed("global.json", "JSON", |text| {
            serde_json::from_str::<Value>(&without_comments(text)).ok()
        });
        if let Some((version, roll_forward)) = global.as_ref().and_then(global_sdk) {
            self.ask(Tool::Dotnet, "global.json", "global.json", Some(version));
            if let Some(Ask {
                from,
                said: Said::Version(wanted),
                ..
            }) = self.asks.last_mut()
                && from == "global.json"
            {
                wanted.roll_forward = roll_forward;
            }
        }
        let projects = self.names.iter().filter(|name| name.ends_with(".csproj"));
        let projects: Vec<String> = projects.cloned().collect();
        self.frameworks(&projects);
        self.frameworks(&["Directory.Build.props".to_owned()]);
    }

    /// What the one of the project files `names` targets that asks for the newest SDK, which
    /// builds what the others target too.
    fn frameworks(&mut self, names: &[String]) {
        let mut newest: Option<(&String, &str, Wanted)> = None;
        for name in names {
            let Some(text) = self.text(name) else {
                continue;
            };
            let targets = target_frameworks(&text);
            let from = match targets.len() {
                0 => continue,
                1 => "TargetFramework",
                _ => "TargetFrameworks",
            };
            let said = targets.join(";");
            if said.contains("$(") {
                let said = said.escape_debug().take(MAX_VERSION).collect();
                self.push(Tool::Dotnet, name, "TargetFramework", Said::Unknown(said));
                return;
            }
            let wanted = Wanted::new(from, &said);
            let newer = newest
                .as_ref()
                .is_none_or(|(.., newest)| newest.lowest() < wanted.lowest());
            if newer {
                newest = Some((name, from, wanted));
            }
        }
        if let Some((name, from, wanted)) = newest {
            self.ask(Tool::Dotnet, name, from, Some(wanted.version));
        }
    }
}

/// Whether a terminal shows `c` as itself, so that it changes nothing around it.
fn shown(c: char) -> bool {
    !c.is_control() && !crate::hidden::is_format(c)
}

/// Whether `text` is a plain version: `20`, `v20.11.1`, `3.13.0rc1`.
fn is_version(text: &str) -> bool {
    let number = text.strip_prefix('v').unwrap_or(text);
    number.len() <= MAX_VERSION
        && number.starts_with(|c: char| c.is_ascii_digit())
        && number
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
}

/// Whether `text` is a hash as `packageManager` has it: `sha512.77d0…`.
fn is_hash(text: &str) -> bool {
    text.len() <= MAX_VERSION
        && text.split_once('.').is_some_and(|(kind, hash)| {
            let all = |text: &str, more: &[u8]| {
                let known = |b: u8| b.is_ascii_alphanumeric() || more.contains(&b);
                !text.is_empty() && text.bytes().all(known)
            };
            all(kind, b"") && all(hash, b"+/=")
        })
}

/// The names and versions in a package.json's `devEngines.<key>`: one, or a list.
fn dev_engines(package: &Value, key: &str) -> Vec<(String, Option<String>)> {
    let said = package
        .get("devEngines")
        .and_then(|engines| engines.get(key));
    let all = match said {
        Some(Value::Array(all)) => all.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    let text = |engine: &Value, key: &str| Some(engine.get(key)?.as_str()?.trim().to_owned());
    all.iter()
        .filter_map(|engine| {
            let version = text(engine, "version").filter(|v| !v.is_empty());
            Some((text(engine, "name")?, version))
        })
        .collect()
}

/// JSON `text` with a space for each `//` and `/* */` comment. One without an end stays, so that
/// the text is no JSON.
fn without_comments(text: &str) -> String {
    let (mut json, mut rest) = (String::with_capacity(text.len()), text);
    let mut quoted = false;
    while let Some(c) = rest.chars().next() {
        let comment = match rest.get(..2).filter(|_| !quoted) {
            Some("//") => Some(rest.find('\n').unwrap_or(rest.len())),
            Some("/*") => match rest[2..].find("*/") {
                Some(end) => Some(end + 4),
                None => {
                    json.push_str(rest);
                    break;
                }
            },
            _ => None,
        };
        let mut len = c.len_utf8();
        if let Some(comment) = comment {
            len = comment;
            json.push(' ');
        } else {
            if quoted && c == '\\' {
                len += rest[1..].chars().next().map_or(0, char::len_utf8);
            }
            quoted ^= c == '"';
            json.push_str(&rest[..len]);
        }
        rest = &rest[len..];
    }
    json
}

/// What the `TargetFramework` and `TargetFrameworks` elements of an MSBuild file say.
fn target_frameworks(project: &str) -> Vec<String> {
    let mut text = String::new();
    for (i, part) in project.split("<!--").enumerate() {
        let shown = if i == 0 {
            part
        } else {
            part.split_once("-->").map_or("", |(_, shown)| shown)
        };
        text.push_str(shown);
    }
    let elements = text.split("<TargetFramework").skip(1);
    let values = elements.filter_map(|element| {
        let (tag, rest) = element.split_once('>')?;
        let tag = tag.strip_prefix('s').unwrap_or(tag);
        let named = tag.is_empty() || tag.starts_with(char::is_whitespace);
        (named && !tag.ends_with('/')).then(|| rest.split('<').next())?
    });
    let mut targets: Vec<String> = Vec::new();
    for target in values.flat_map(|value| value.split(';')).map(str::trim) {
        if !target.is_empty() && !targets.iter().any(|t| t == target) {
            targets.push(target.to_owned());
        }
    }
    targets
}

/// The rules of one .gitignore.
struct Ignore {
    /// The folder it is in.
    base: String,
    patterns: RegexSet,
    /// Of each pattern: whether it takes back an earlier one, and whether it is for folders
    /// only.
    rules: Vec<(bool, bool)>,
}

impl Ignore {
    fn of(base: &str, text: &str) -> Option<Self> {
        let (mut patterns, mut rules) = (Vec::new(), Vec::new());
        for line in text.lines() {
            let mut rule = line.trim_end_matches(' ');
            if rule.ends_with('\\') && rule.len() < line.len() {
                rule = &line[..rule.len() + 1];
            }
            if rule.starts_with('#') {
                continue;
            }
            let (back, rule) = rule.strip_prefix('!').map_or((false, rule), |r| (true, r));
            let (folders, rule) = rule.strip_suffix('/').map_or((false, rule), |r| (true, r));
            if let Some(pattern) = ignore_pattern(rule) {
                patterns.push(pattern);
                rules.push((back, folders));
            }
        }
        Some(Self {
            base: base.to_owned(),
            patterns: RegexSet::new(patterns).ok()?,
            rules,
        })
    }

    /// What the last rule for `path` says. None: no rule is for it.
    fn says(&self, path: &str, is_dir: bool) -> Option<bool> {
        let path = match self.base.as_str() {
            "" => path,
            base => path.strip_prefix(base)?.strip_prefix('/')?,
        };
        let matches = self.patterns.matches(path);
        let mut rules = matches.iter().rev().map(|at| self.rules[at]);
        let last = rules.find(|(_, folders)| is_dir || !folders);
        last.map(|(back, _)| !back)
    }
}

/// Whether git ignores `path` by `ignores`, those of the folders nearest the top first.
fn ignored(ignores: &[Rc<Ignore>], path: &str, is_dir: bool) -> bool {
    let mut says = ignores.iter().rev().map(|i| i.says(path, is_dir));
    says.find_map(|said| said).unwrap_or(false)
}

/// The regular expression of a .gitignore pattern. None when it matches nothing.
fn ignore_pattern(rule: &str) -> Option<String> {
    let anchored = rule.contains('/');
    let rule = rule.strip_prefix('/').unwrap_or(rule);
    if rule.is_empty() {
        return None;
    }
    let mut pattern = String::from(if anchored { "(?s)^" } else { "(?s)(?:^|/)" });
    let mut rest = rule;
    while let Some(c) = rest.chars().next() {
        let starts = rest.len() == rule.len() || rule[..rule.len() - rest.len()].ends_with('/');
        let mut len = c.len_utf8();
        match c {
            '*' if starts && rest.starts_with("**/") => {
                pattern.push_str("(?:.*/)?");
                len = 3;
            }
            '*' if starts && rest == "**" => {
                pattern.push_str(".+");
                len = 2;
            }
            '*' => {
                pattern.push_str("[^/]*");
                len = rest.len() - rest.trim_start_matches('*').len();
            }
            '?' => pattern.push_str("[^/]"),
            '[' => len = class(rest, &mut pattern)?,
            '\\' => {
                let escaped = rest[1..].chars().next()?;
                pattern.push_str(&regex::escape(&escaped.to_string()));
                len += escaped.len_utf8();
            }
            c => pattern.push_str(&regex::escape(&c.to_string())),
        }
        rest = &rest[len..];
    }
    pattern.push('$');
    Some(pattern)
}

/// The classes git knows in brackets (`[[:digit:]]`).
const CLASSES: [&str; 12] = [
    "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
    "upper", "xdigit",
];

/// Adds the characters `rest` starts with in brackets (`[Dd]`, `[!a-z]`, `[[:digit:]]`) to
/// `pattern`, never `/`, and gives the length of them. None when they have no end, or name a
/// class git doesn't know.
fn class(rest: &str, pattern: &mut String) -> Option<usize> {
    let inner = &rest[1..];
    let not = inner.starts_with(['!', '^']);
    let inner = &inner[usize::from(not)..];
    // A character, which a backslash may come before.
    let next = |chars: &mut std::str::Chars| match chars.next()? {
        '\\' => chars.next(),
        c => Some(c),
    };
    let mut set = String::new();
    let mut left = inner;
    // A bracket that comes first is one of them.
    while left.len() == inner.len() || !left.starts_with(']') {
        let named = left.strip_prefix("[:").and_then(|l| l.split_once(']'));
        if let Some((name, after)) = named
            && let Some(name) = name.strip_suffix(':')
        {
            if !CLASSES.contains(&name) {
                return None;
            }
            set.push_str(&format!("[:{name}:]"));
            left = after;
            continue;
        }
        let mut chars = left.chars();
        let from = next(&mut chars)?;
        let mut to = from;
        if let Some(end) = chars.as_str().strip_prefix('-')
            && !end.starts_with(']')
        {
            chars = end.chars();
            to = next(&mut chars)?;
        }
        // A range that is the wrong way around has no character.
        if from <= to {
            set.push_str(&format!("\\x{{{:x}}}-\\x{{{:x}}}", from as u32, to as u32));
        }
        left = chars.as_str();
    }
    match (not, set.is_empty()) {
        (true, _) => pattern.push_str(&format!("[^/{set}]")),
        (false, true) => return None,
        (false, false) => pattern.push_str(&format!("[{set}&&[^/]]")),
    }
    Some(rest.len() - left.len() + 1)
}

#[cfg(test)]
mod tests;
