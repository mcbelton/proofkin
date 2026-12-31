//! Whether a pull request's failed CI looks unrelated to its change (#4664), from what was read
//! of it: [`decide`] asks GitHub nothing. It says so only when every failed job's log names every
//! failure, each of those tests passed on main's latest finished run of the same workflow, the
//! change leaves the test's own file alone, and either the test timed out or the change leaves
//! alone all the test depends on ([`Graph`]). Anything it can't tell goes to the model.
//! [`super::unrelated_rerun`] acts on it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{
    CiLog, FailedCheck, called_through, excerpt, failed_test, named_failures, other_job,
    plain_words, runs_gate, same_test, short_test,
};
use crate::changed_tests::test_functions;
use crate::pulls::claims::CiTests;

/// A failed job of the pull request's CI.
pub(crate) struct FailedJob<'a> {
    pub(crate) check: &'a FailedCheck,
    pub(crate) log: &'a CiLog,
    /// It ran on Windows: main's results there count for it, and no others.
    pub(crate) windows: bool,
    /// The tests of main's latest finished run of this job's workflow; none when they couldn't
    /// be read.
    pub(crate) main: Option<&'a [CiTests]>,
}

/// The repository at the pull request's head.
pub(crate) struct Tree<'a> {
    /// The path of every file, with `/`.
    pub(crate) files: &'a BTreeSet<String>,
    /// A file's text; none when it can't be read.
    pub(crate) read: &'a dyn Fn(&str) -> Option<String>,
}

/// What to do about a pull request's failed CI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Every failure looks unrelated to the change: these tests failed.
    Unrelated(Vec<UnrelatedTest>),
    /// A model looks at it.
    Model(Why),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnrelatedTest {
    /// Its evidence id: `ui::a_test`.
    pub(crate) id: String,
    pub(crate) timed_out: bool,
}

/// Why failed CI goes to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    NothingFailed,
    /// The list of changed files couldn't be read whole.
    ChangeUnread,
    LogUnread {
        job: String,
    },
    /// The log ends before a step's exit.
    LogCut {
        job: String,
    },
    CompileError {
        job: String,
    },
    NoNamedTest {
        job: String,
    },
    /// Something else than the tests it names failed in the job too.
    OtherFailure {
        job: String,
        what: String,
    },
    MainUnread {
        job: String,
    },
    NotPassedOnMain {
        test: String,
        how: String,
    },
    OwnFileUnknown {
        test: String,
    },
    OwnFileChanged {
        test: String,
        file: String,
    },
    DependencyChanged {
        test: String,
        file: String,
    },
    DependencyUnknown {
        test: String,
        what: String,
    },
    /// Some failures look related to the change, and others don't.
    Mixed {
        related: Vec<String>,
        unrelated: Vec<String>,
    },
}

impl Why {
    fn related(&self) -> bool {
        matches!(
            self,
            Self::OwnFileChanged { .. } | Self::DependencyChanged { .. }
        )
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let w = |text: &str| plain_words(text);
        let list = |tests: &[String]| {
            let tests: Vec<String> = tests.iter().map(|t| format!("`{}`", w(t))).collect();
            tests.join(", ")
        };
        match self {
            Self::NothingFailed => f.write_str("no failed job was given"),
            Self::ChangeUnread => {
                f.write_str("the list of files the pull request changes couldn't be read whole")
            }
            Self::LogUnread { job } => write!(f, "the log of `{}` couldn't be read", w(job)),
            Self::LogCut { job } => write!(f, "the log of `{}` is cut", w(job)),
            Self::CompileError { job } => write!(f, "`{}` has a compile error", w(job)),
            Self::NoNamedTest { job } => {
                write!(f, "`{}` failed without naming a failed test", w(job))
            }
            Self::OtherFailure { job, what } => {
                let (job, what) = (w(job), w(what));
                write!(f, "`{job}` failed on more than the tests it names: {what}")
            }
            Self::MainUnread { job } => {
                let job = w(job);
                write!(
                    f,
                    "main's results for the workflow of `{job}` couldn't be read"
                )
            }
            Self::NotPassedOnMain { test, how } => {
                let (test, how) = (w(test), w(how));
                write!(
                    f,
                    "`{test}` didn't pass on main's latest finished run: {how}"
                )
            }
            Self::OwnFileUnknown { test } => {
                write!(f, "the file of `{}` couldn't be told", w(test))
            }
            Self::OwnFileChanged { test, file } => {
                let (test, file) = (w(test), w(file));
                write!(f, "the pull request changes `{file}`, the file of `{test}`")
            }
            Self::DependencyChanged { test, file } => {
                let (test, file) = (w(test), w(file));
                write!(
                    f,
                    "the pull request changes `{file}`, which `{test}` depends on"
                )
            }
            Self::DependencyUnknown { test, what } => {
                let (test, what) = (w(test), w(what));
                write!(f, "what `{test}` depends on couldn't be told: {what}")
            }
            Self::Mixed { related, unrelated } => write!(
                f,
                "{} may have failed for the change, though {} didn't",
                list(related),
                list(unrelated)
            ),
        }
    }
}

/// Whether the failures of `jobs`, all the failed jobs of a pull request, look unrelated to the
/// files it changes, `changed`: every one, a renamed file by both paths, or none when they
/// couldn't be read whole. It reads the package's Rust source from `tree`, so call it where
/// blocking is fine.
pub(crate) fn decide(
    jobs: &[FailedJob<'_>],
    changed: Option<&[String]>,
    tree: &Tree<'_>,
) -> Decision {
    match judge(jobs, changed, tree) {
        Ok(tests) => Decision::Unrelated(tests),
        Err(why) => Decision::Model(why),
    }
}

fn judge(
    jobs: &[FailedJob<'_>],
    changed: Option<&[String]>,
    tree: &Tree<'_>,
) -> Result<Vec<UnrelatedTest>, Why> {
    if jobs.is_empty() {
        return Err(Why::NothingFailed);
    }
    // A pull request changes something: an empty list wasn't read whole either.
    let changed = changed
        .filter(|files| !files.is_empty())
        .ok_or(Why::ChangeUnread)?;
    // A job that only collects the others' results names a test without how it failed, so the
    // jobs of one system say together whether it timed out.
    let mut failed: BTreeMap<(bool, String), HowItFailed> = BTreeMap::new();
    for job in jobs {
        for (id, how) in failed_tests(job, jobs)? {
            passed_on_main(job, &id)?;
            let known = failed.entry((job.windows, id)).or_default();
            known.timed_out |= how.timed_out;
            known.otherwise |= how.otherwise;
        }
    }
    let packages = Packages::of(tree);
    let (mut unrelated, mut related) = (Vec::new(), Vec::new());
    for ((_, id), how) in failed {
        let timed_out = how.timed_out && !how.otherwise;
        match packages.unrelated(&id, timed_out, changed) {
            Ok(()) => unrelated.push(UnrelatedTest { id, timed_out }),
            Err(why) if why.related() => related.push((id, why)),
            Err(why) => return Err(why),
        }
    }
    if related.is_empty() {
        return Ok(unrelated);
    }
    if unrelated.is_empty() {
        return Err(related.swap_remove(0).1);
    }
    Err(Why::Mixed {
        related: related.into_iter().map(|(id, _)| id).collect(),
        unrelated: unrelated.into_iter().map(|test| test.id).collect(),
    })
}

/// How the lines that name a failed test say it failed: neither, when they only list it.
#[derive(Debug, Default, Clone, Copy)]
struct HowItFailed {
    timed_out: bool,
    otherwise: bool,
}

/// The tests that failed in `job`, by evidence id, when its log accounts for its whole failure.
fn failed_tests(
    job: &FailedJob<'_>,
    jobs: &[FailedJob<'_>],
) -> Result<BTreeMap<String, HowItFailed>, Why> {
    let name = || job.check.name.clone();
    let other = |what: &str| Why::OtherFailure {
        job: name(),
        what: what.to_owned(),
    };
    let log = job.log.whole.as_deref().filter(|_| job.log.kept.is_none());
    let log = log.ok_or_else(|| Why::LogUnread { job: name() })?;
    if let Some(why) = &job.log.github_failure {
        return Err(other(&why.to_string()));
    }
    let mut timed_out = BTreeSet::new();
    let mut otherwise = Vec::new();
    let (mut explained, mut exits) = (false, 0);
    // What else failed, told once the whole log shows no compile error and names a test.
    let mut more: Option<String> = None;
    for line in log.lines() {
        let text = excerpt::own_text(line);
        if text.starts_with("error[E") || text.starts_with("error: could not compile") {
            return Err(Why::CompileError { job: name() });
        }
        if let Some(test) = failed_test(&text) {
            explained = true;
            match text.split_whitespace().next() {
                Some("TIMEOUT") => drop(timed_out.insert(test.0)),
                Some("TEST") => {}
                _ => otherwise.push(test),
            }
        } else if unnamed_failure(&text) {
            more.get_or_insert(text);
        } else if let Some(error) = text.strip_prefix("##[error]") {
            if error.starts_with("Process completed with exit code") {
                if !explained {
                    more.get_or_insert_with(|| "a step that names no failed test".to_owned());
                }
                explained = false;
                exits += 1;
            } else if other_job(&text).is_some_and(|(gate, _)| {
                // A failed job judged on its own here.
                jobs.iter().any(|other| {
                    !std::ptr::eq(other.check, job.check)
                        && runs_gate(called_through(&other.check.name).1, gate)
                })
            }) {
                explained = true;
            } else {
                more.get_or_insert_with(|| error.to_owned());
            }
        }
    }

    let mut named = Vec::new();
    let complete = named_failures(log, |test, qualified, target| {
        let target = target.map(str::to_owned);
        named.push((test, qualified, target));
    });
    if named.is_empty() {
        return Err(Why::NoNamedTest { job: name() });
    }
    if let Some(what) = more {
        return Err(other(&what));
    }
    if !complete {
        return Err(other("another check, or a test it doesn't name"));
    }
    if exits == 0 {
        return Err(Why::LogCut { job: name() });
    }

    let mut ids: BTreeSet<String> = BTreeSet::new();
    for (test, _, _) in named.iter().filter(|(_, qualified, _)| *qualified) {
        ids.insert(test.clone());
    }
    for (test, _, target) in named.iter().filter(|(_, qualified, _)| !*qualified) {
        if let Some(target) = target {
            ids.insert(format!("{target}::{}", short_test(test)));
        } else if !ids.iter().any(|id| same_test((id, true), (test, false))) {
            // nextest shows the failed test's own output, which names it without its target.
            return Err(Why::OwnFileUnknown { test: test.clone() });
        }
    }
    let how = |id: &String| HowItFailed {
        timed_out: timed_out.contains(id),
        otherwise: otherwise
            .iter()
            .any(|(test, qualified)| same_test((id, true), (test, *qualified))),
    };
    Ok(ids.into_iter().map(|id| (id.clone(), how(&id))).collect())
}

/// A line that says a test failed in a form [`failed_test`] doesn't read: a documentation test
/// or one that should panic, a test that leaked too, or an attempt of a retried one.
fn unnamed_failure(text: &str) -> bool {
    let mut words = text.split_whitespace();
    match words.next() {
        Some("test") => text.contains(" ... FAILED"),
        Some("FAIL") => words.next() == Some("+"),
        Some("XFAIL") => true,
        Some("TRY") => words.nth(1).is_some_and(|status| status != "PASS"),
        _ => false,
    }
}

fn passed_on_main(job: &FailedJob<'_>, id: &str) -> Result<(), Why> {
    let main = job.main.ok_or_else(|| Why::MainUnread {
        job: job.check.name.clone(),
    })?;
    let mut results = main
        .iter()
        .filter(|run| run.windows == job.windows)
        .filter_map(|run| run.tests.get(id))
        .peekable();
    let how = if results.peek().is_none() {
        "it isn't among the tests that ran"
    } else {
        match results.find(|result| *result != "ok") {
            None => return Ok(()),
            Some(result) => result,
        }
    };
    Err(Why::NotPassedOnMain {
        test: id.to_owned(),
        how: how.to_owned(),
    })
}

/// The Cargo packages of a repository.
struct Packages<'a> {
    tree: &'a Tree<'a>,
    /// Each by its folder (empty for the repository's root), with its source once it's needed.
    graphs: BTreeMap<String, OnceCell<Graph<'a>>>,
}

impl<'a> Packages<'a> {
    fn of(tree: &'a Tree<'a>) -> Self {
        let graphs = tree
            .files
            .iter()
            .filter(|file| file_name(file) == "Cargo.toml")
            .map(|file| (folder(file).to_owned(), OnceCell::new()))
            .collect();
        Self { tree, graphs }
    }

    /// The nearest package above `file`.
    fn package_of(&self, file: &str) -> Option<&str> {
        self.graphs
            .keys()
            .filter(|package| inside(file, package))
            .max_by_key(|package| package.len())
            .map(String::as_str)
    }

    /// Whether failed test `id` looks unrelated to a change of files `changed`.
    fn unrelated(&self, id: &str, timed_out: bool, changed: &[String]) -> Result<(), Why> {
        let test = || id.to_owned();
        let changes = |file: &str| changed.iter().any(|path| path == file);
        // A script's test is named by its file.
        if self.tree.files.contains(id) || changes(id) {
            return Err(if changes(id) {
                Why::OwnFileChanged {
                    test: test(),
                    file: test(),
                }
            } else {
                Why::DependencyUnknown {
                    test: test(),
                    what: "only a Rust test's can be".to_owned(),
                }
            });
        }
        let mut places = Vec::new();
        if let Some((target, name)) = id.split_once("::") {
            for (package, graph) in &self.graphs {
                if self.tree.files.iter().any(|f| roots(package, target, f)) {
                    let graph = graph.get_or_init(|| Graph::of(self.tree, package));
                    places.extend(graph.find(target, name).into_iter().map(|at| (graph, at)));
                }
            }
        }
        let [(graph, own)] = places[..] else {
            return Err(Why::OwnFileUnknown { test: test() });
        };
        let file = &graph.modules[own].file;
        if changes(file) {
            return Err(Why::OwnFileChanged {
                test: test(),
                file: file.clone(),
            });
        }
        if timed_out {
            return Ok(());
        }
        let on = |file: &String| Why::DependencyChanged {
            test: test(),
            file: file.clone(),
        };
        if let Some(file) = changed.iter().find(|f| self.for_every_test(graph, f)) {
            return Err(on(file));
        }
        let unknown = match graph.depends_on(own, changed) {
            Ok(None) => self.another_crate(&graph.package, changed),
            Ok(unknown) => unknown,
            Err(file) => return Err(on(file)),
        };
        match unknown {
            None => Ok(()),
            Some(what) => Err(Why::DependencyUnknown { test: test(), what }),
        }
    }

    /// Whether `file` builds or runs every test: a manifest, the lock file, a build script, the
    /// settings of Cargo, nextest and the CI workflows, a file those workflows name, or a script
    /// that a script they name, in the same folder, names too, as an import does.
    fn for_every_test(&self, graph: &Graph<'_>, file: &str) -> bool {
        let workflow =
            |f: &str| f.starts_with(".github/workflows/") || f.starts_with(".github/actions/");
        let name = file_name(file);
        let stem = name.split('.').next().unwrap_or(name);
        let helps = |f: &String, text: &str| {
            f != file
                && is_script(f)
                && folder(f) == folder(file)
                && text.contains(f.as_str())
                && (self.tree.read)(f).is_none_or(|script| script.contains(stem))
        };
        let runs = |text: &str| {
            text.contains(file)
                || (is_script(file) && self.tree.files.iter().any(|f| helps(f, text)))
        };
        matches!(
            name,
            "Cargo.toml" | "Cargo.lock" | "build.rs" | "rust-toolchain" | "rust-toolchain.toml"
        ) || graph.build.as_deref() == Some(file)
            || folder(file).split('/').any(|part| part == ".cargo")
            || (folder(file).ends_with(".config") && name.starts_with("nextest"))
            || workflow(file)
            || (self.tree.files.iter())
                .filter(|f| workflow(f))
                .any(|f| (self.tree.read)(f).is_none_or(|text| runs(&text)))
    }

    /// A changed file of another package, which this one may be built with.
    fn another_crate(&self, package: &str, changed: &[String]) -> Option<String> {
        let file = changed.iter().find(|file| {
            self.package_of(file).is_some_and(|other| {
                other != package && (!inside(package, other) || file.ends_with(".rs"))
            })
        })?;
        Some(format!("{file} is another crate's"))
    }
}

/// Whether `file` is the root of target `target`, as evidence ids name it, of `package`.
fn roots(package: &str, target: &str, file: &str) -> bool {
    let Some(rest) = within(file, package) else {
        return false;
    };
    match (target, rest.split('/').collect::<Vec<_>>().as_slice()) {
        ("lib", ["src", "lib.rs"]) | ("bin", ["src", "main.rs"] | ["src", "bin", _, "main.rs"]) => {
            true
        }
        ("bin", ["src", "bin", file]) => file.ends_with(".rs"),
        (target, ["tests", file]) => file.strip_suffix(".rs") == Some(target),
        (target, ["tests", name, "main.rs"]) => *name == target,
        _ => false,
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// `file`'s path in `folder`, which is empty for the repository's root.
fn within<'a>(file: &'a str, folder: &str) -> Option<&'a str> {
    if folder.is_empty() {
        return Some(file);
    }
    file.strip_prefix(folder)?.strip_prefix('/')
}

/// Whether `path` is `folder` or in it.
fn inside(path: &str, folder: &str) -> bool {
    path == folder || within(path, folder).is_some()
}

/// `path`, read from `folder`, as a path from the repository's root; none outside it.
fn resolved(folder: &str, path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// A script can load files no Rust source names.
fn is_script(file: &str) -> bool {
    let extension = file_name(file).rsplit_once('.').map_or("", |(_, ext)| ext);
    matches!(
        extension,
        "js" | "cjs" | "mjs" | "ts" | "py" | "sh" | "ps1" | "cmd" | "bat"
    )
}

/// The Rust source of a package: the modules of all its targets and what each depends on, found
/// by name. Where names can't tell two things apart, a module depends on both.
struct Graph<'a> {
    tree: &'a Tree<'a>,
    package: String,
    /// The library's name in a `use`.
    library: String,
    /// The build script's file.
    build: Option<String>,
    /// Each target's root, by target.
    targets: Vec<String>,
    modules: Vec<Module>,
    /// The modules at each path of a target: more than one where `cfg` picks the file.
    paths: BTreeMap<(usize, Vec<String>), Vec<usize>>,
}

struct Module {
    target: usize,
    path: Vec<String>,
    file: String,
    source: Source,
    children: Vec<usize>,
    /// Something in it that can't be followed.
    unknown: Option<String>,
}

impl<'a> Graph<'a> {
    fn of(tree: &'a Tree<'a>, package: &str) -> Self {
        let at = |path: &str| resolved(package, path).unwrap_or_default();
        let manifest = (tree.read)(&at("Cargo.toml")).unwrap_or_default();
        let manifest = Manifest::of(&manifest);
        let build = at(manifest.build.as_deref().unwrap_or("build.rs"));
        let build = Some(build).filter(|file| tree.files.contains(file));
        let is_root = |file: &str| {
            within(file, package).is_some_and(|rest| {
                let test = rest.strip_prefix("tests/").map(|test| {
                    test.strip_suffix("/main.rs")
                        .or_else(|| test.strip_suffix(".rs"))
                        .unwrap_or_default()
                });
                let target = test.filter(|test| !test.contains('/'));
                ["lib", "bin"]
                    .into_iter()
                    .chain(target)
                    .any(|target| roots(package, target, file))
            })
        };
        let mut graph = Self {
            tree,
            package: package.to_owned(),
            library: manifest.library.unwrap_or_default(),
            targets: (tree.files.iter())
                .filter(|file| is_root(file) || Some(*file) == build.as_ref())
                .cloned()
                .collect(),
            build,
            modules: Vec::new(),
            paths: BTreeMap::new(),
        };
        for target in 0..graph.targets.len() {
            graph.add(target, Vec::new(), graph.targets[target].clone(), true);
        }
        graph
    }

    /// Adds `file` as the module at `path` of `target`, and the modules it declares. `owner`
    /// says those are in its own folder, not one named after it.
    fn add(&mut self, target: usize, path: Vec<String>, file: String, owner: bool) -> usize {
        let text = (self.tree.read)(&file);
        let mut unknown = text.is_none().then(|| format!("{file} can't be read"));
        let source = Source::of(&text.unwrap_or_default());
        let index = self.modules.len();
        let stem = file.strip_suffix(".rs").unwrap_or(&file);
        let home = if owner { folder(&file) } else { stem }.to_owned();
        let declared = source.declared.clone();
        for inline in &source.inline {
            let path = [path.as_slice(), inline].concat();
            self.paths.entry((target, path)).or_default().push(index);
        }
        let key = (target, path.clone());
        self.paths.entry(key).or_default().push(index);
        self.modules.push(Module {
            target,
            path: path.clone(),
            file: file.clone(),
            source,
            children: Vec::new(),
            unknown: None,
        });
        let mut children = Vec::new();
        for module in declared {
            let name = &module.name;
            let home = resolved(&home, &module.scope.join("/")).unwrap_or_default();
            // A path in an inline module starts from that module's folder.
            let from = if module.scope.is_empty() {
                folder(&file)
            } else {
                &home
            };
            let mut files: Vec<(Option<String>, bool)> = (module.paths.iter())
                .map(|path| (resolved(from, path), true))
                .collect();
            if module.maybe {
                files.push((resolved(&home, &format!("{name}.rs")), false));
                files.push((resolved(&home, &format!("{name}/mod.rs")), true));
            }
            let mut found = false;
            for (file, owner) in files {
                let Some(file) = file.filter(|file| self.tree.files.contains(file)) else {
                    continue;
                };
                found = true;
                let name = std::slice::from_ref(name);
                let path = [path.as_slice(), &module.scope, name].concat();
                // A file that declares itself doesn't build.
                if path.len() <= 32 {
                    children.push(self.add(target, path, file, owner));
                }
            }
            if !found {
                unknown.get_or_insert_with(|| format!("module {name} of {file} has no file"));
            }
        }
        self.modules[index].children = children;
        self.modules[index].unknown = unknown;
        index
    }

    /// The modules whose file has the test of evidence target `target` named `name`, one for
    /// each such test.
    fn find(&self, target: &str, name: &str) -> Vec<usize> {
        let function = name.rsplit("::").next().unwrap_or(name);
        let mut found = Vec::new();
        for (index, module) in self.modules.iter().enumerate() {
            if !roots(&self.package, target, &self.targets[module.target])
                || !module.source.functions.contains(function)
            {
                continue;
            }
            let text = (self.tree.read)(&module.file).unwrap_or_default();
            for (path, _) in test_functions(&text.replace('\r', "")) {
                let mut full = module.path.clone();
                full.push(path);
                if short_test(&full.join("::")) == short_test(name) {
                    found.push(index);
                }
            }
        }
        found
    }

    /// The modules path `path` names in module `from`, in its inline module `scope`: the
    /// deepest one of the path. None for a path of another crate, or a type's or function's.
    fn named(&self, from: &Module, scope: &[String], path: &[String]) -> &[usize] {
        let mut target = from.target;
        let mut at = [from.path.as_slice(), scope].concat();
        let mut rest = path;
        let first = rest.first().map_or("", String::as_str);
        match first {
            "crate" => at.clear(),
            "self" | "super" => {}
            _ => {
                let mut child = at.clone();
                child.push(first.to_owned());
                if !self.paths.contains_key(&(target, child)) {
                    let library = (self.targets.iter())
                        .position(|root| roots(&self.package, "lib", root))
                        .filter(|_| first == self.library);
                    let Some(library) = library else {
                        return &[];
                    };
                    target = library;
                    at.clear();
                    rest = &rest[1..];
                }
            }
        }
        while let Some((name, more)) = rest.split_first() {
            match name.as_str() {
                "crate" | "self" => {}
                "super" => drop(at.pop()),
                name => {
                    at.push(name.to_owned());
                    if !self.paths.contains_key(&(target, at.clone())) {
                        at.pop();
                        break;
                    }
                }
            }
            rest = more;
        }
        self.paths.get(&(target, at)).map_or(&[], Vec::as_slice)
    }

    /// Whether the test in module `own` depends on a file of `changed`: `Err` with that file, or
    /// what can't be told of its dependencies, if anything.
    fn depends_on<'c>(
        &self,
        own: usize,
        changed: &'c [String],
    ) -> Result<Option<String>, &'c String> {
        let is_binary = |i: &usize| {
            let m = &self.modules[*i];
            m.path.is_empty() && roots(&self.package, "bin", &self.targets[m.target])
        };
        let mut next = vec![own];
        next.extend(
            (0..self.modules.len()).filter(|i| Some(&self.modules[*i].file) == self.build.as_ref()),
        );
        let mut seen = BTreeSet::new();
        let mut unknown = None;
        while let Some(index) = next.pop() {
            if !seen.insert(index) {
                continue;
            }
            let module = &self.modules[index];
            let source = &module.source;
            if let Some(file) = changed.iter().find(|file| **file == module.file) {
                return Err(file);
            }
            // The modules above say how it is built, by the attributes of its `mod` and theirs.
            let above = (0..module.path.len())
                .filter_map(|n| self.paths.get(&(module.target, module.path[..n].to_vec())))
                .flatten()
                .map(|above| &self.modules[*above].file);
            for above in above {
                if let Some(file) = changed.iter().find(|file| *file == above) {
                    return Err(file);
                }
            }
            let read = self.reads(module, changed)?;
            unknown = unknown.or_else(|| module.unknown.clone()).or(read);
            next.extend(&module.children);
            for (scope, path) in &source.paths {
                next.extend(self.named(module, scope, path));
            }
            if source.runs_binary {
                next.extend((0..self.modules.len()).filter(is_binary));
            }
            for (other, m) in self.modules.iter().enumerate() {
                // A method or a trait it uses can be in a module that it doesn't name.
                let extends = m.target == module.target
                    && (m.source.extended.iter())
                        .any(|n| source.types.contains(n) && !m.source.types.contains(n));
                if extends || !source.macros_used.is_disjoint(&m.source.macros) {
                    next.push(other);
                }
            }
        }
        Ok(unknown)
    }

    /// Whether `module` embeds or reads a file of `changed`, as [`Graph::depends_on`] says it.
    fn reads<'c>(
        &self,
        module: &Module,
        changed: &'c [String],
    ) -> Result<Option<String>, &'c String> {
        let file = &module.file;
        let mut unknown = module.source.unknown.map(|what| format!("{file} {what}"));
        for read in &module.source.reads {
            let from = match read.from {
                From::File => folder(file),
                From::Package | From::Mentioned { .. } => &self.package,
            };
            let mentioned = matches!(read.from, From::Mentioned { .. });
            // Up to where a computed name starts.
            let (path, start) = if read.whole {
                (read.path.as_str(), None)
            } else {
                let (folder, start) = read.path.rsplit_once('/').unwrap_or(("", &read.path));
                (folder, Some(start).filter(|start| !start.is_empty()))
            };
            let Some(path) = resolved(from, path) else {
                continue;
            };
            let all = path == self.package && start.is_none();
            if all {
                if !matches!(read.from, From::Mentioned { opened: false, .. }) {
                    unknown.get_or_insert_with(|| format!("{file} reads files by computed paths"));
                }
                continue;
            }
            let folders = match read.from {
                // What `join` is given is in a folder that is read by itself.
                From::Mentioned { joined, .. } => !joined || read.path.contains('/'),
                _ => true,
            };
            let covers = |f: &str| match start {
                Some(start) => within(f, &path).is_some_and(|rest| rest.starts_with(start)),
                None => f == path || (folders && inside(f, &path)),
            };
            if let Some(file) = changed.iter().find(|f| covers(f)) {
                return Err(file);
            }
            let script =
                |f: &&String| is_script(f) && if mentioned { **f == path } else { covers(f) };
            if !read.embedded
                && let Some(script) = self.tree.files.iter().find(script)
            {
                unknown.get_or_insert_with(|| {
                    format!("{file} uses {script}, which can load other files")
                });
            }
        }
        Ok(unknown)
    }
}

/// What a `Cargo.toml` says that the source depends on.
#[derive(Default)]
struct Manifest {
    library: Option<String>,
    build: Option<String>,
}

impl Manifest {
    fn of(text: &str) -> Self {
        let mut manifest = Self::default();
        let mut section = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line;
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().strip_prefix('"');
            let Some((value, _)) = value.and_then(|value| value.split_once('"')) else {
                continue;
            };
            match (section, key.trim()) {
                ("[package]", "name") if manifest.library.is_none() => {
                    manifest.library = Some(value.replace('-', "_"));
                }
                ("[lib]", "name") => manifest.library = Some(value.to_owned()),
                ("[package]", "build") => manifest.build = Some(value.to_owned()),
                _ => {}
            }
        }
        manifest
    }
}

/// A module declared without its body: `mod name;`.
#[derive(Debug, Clone)]
struct Declared {
    scope: Vec<String>,
    name: String,
    /// The files its `path` attributes give.
    paths: Vec<String>,
    /// Its usual file counts too: it has no such attribute, or only on some systems.
    maybe: bool,
}

/// Where the path of a file the source reads starts.
#[derive(Debug, Clone, Copy)]
enum From {
    /// The source file's own folder.
    File,
    /// The package's folder.
    Package,
    /// The package's folder, if this text is a path at all, as tests run there: `opened` says
    /// that a function which takes a path is given it, and `joined` that `join` is.
    Mentioned { opened: bool, joined: bool },
}

#[derive(Debug)]
struct Read {
    from: From,
    path: String,
    /// False when the rest of the path is computed.
    whole: bool,
    /// Its text is built in: whatever runs it runs it elsewhere.
    embedded: bool,
}

/// What a Rust file's text says that a dependency can come from.
#[derive(Debug, Default)]
struct Source {
    declared: Vec<Declared>,
    /// The path of each module it has the body of.
    inline: Vec<Vec<String>>,
    /// Each path it names, with the inline module that does.
    paths: Vec<(Vec<String>, Vec<String>)>,
    functions: BTreeSet<String>,
    types: BTreeSet<String>,
    /// The names in the headers of its `impl` blocks.
    extended: BTreeSet<String>,
    macros: BTreeSet<String>,
    macros_used: BTreeSet<String>,
    reads: Vec<Read>,
    runs_binary: bool,
    unknown: Option<&'static str>,
}

const BY_COMPUTED_PATH: &str = "reads files by computed paths";

impl Source {
    fn of(text: &str) -> Self {
        let code = Code(tokens(text));
        let mut source = Self::default();
        let mut mods: Vec<(String, usize)> = Vec::new();
        let mut depth = 0usize;
        // The `path` attributes before the next item, and whether each is conditional.
        let mut files: Vec<(String, bool)> = Vec::new();
        let mut at = 0;
        while at < code.0.len() {
            let scope = || {
                mods.iter()
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>()
            };
            match &code.0[at] {
                Token::Mark('{') => {
                    depth += 1;
                    files.clear();
                }
                Token::Mark('}') => {
                    if mods.last().is_some_and(|(_, opened)| *opened == depth) {
                        mods.pop();
                    }
                    depth = depth.saturating_sub(1);
                    files.clear();
                }
                Token::Mark(';') => files.clear(),
                Token::Mark('#') => {
                    let open = at + 1 + usize::from(code.is(at + 1, '!'));
                    if code.is(open, '[') {
                        let end = code.closing(open);
                        for i in open + 1..end {
                            let Some(text) = code.text(i) else {
                                continue;
                            };
                            if code.is(i - 1, '=') && code.word(i - 2) == Some("path") {
                                files.push((text.to_owned(), i - 2 != open + 1));
                            } else if text.contains("::") {
                                // As serde's `with = "crate::times"` names one.
                                let path = text.split("::").map(str::to_owned).collect();
                                source.paths.push((scope(), path));
                            }
                        }
                    }
                }
                Token::Mark(_) => {}
                Token::Text(text) => source.text(&code, at, text),
                Token::Word(word) => {
                    let next = code.word(at + 1);
                    match (word.as_str(), next) {
                        ("mod", Some(name)) if code.is(at + 2, ';') => {
                            source.declared.push(Declared {
                                scope: scope(),
                                name: name.to_owned(),
                                maybe: files.iter().all(|(_, conditional)| *conditional),
                                paths: files.drain(..).map(|(file, _)| file).collect(),
                            });
                        }
                        ("mod", Some(name)) if code.is(at + 2, '{') => {
                            depth += 1;
                            mods.push((name.to_owned(), depth));
                            let path = mods.iter().map(|(name, _)| name.clone()).collect();
                            source.inline.push(path);
                            files.clear();
                            at += 3;
                            continue;
                        }
                        ("use", _) if !code.is(at + 1, '<') => {
                            let mut paths = Vec::new();
                            at = code.used(at + 1, &[], &mut paths);
                            let scope = scope();
                            let paths = paths.into_iter().map(|path| (scope.clone(), path));
                            source.paths.extend(paths);
                            continue;
                        }
                        ("fn", Some(name)) => drop(source.functions.insert(name.to_owned())),
                        ("struct" | "enum" | "union" | "trait" | "type", Some(name)) => {
                            source.types.insert(name.to_owned());
                        }
                        ("impl", _) if code.starts_item(at) => {
                            let header = code.0[at + 1..].iter();
                            let header = header.take_while(|token| **token != Token::Mark('{'));
                            source
                                .extended
                                .extend(header.filter_map(|token| match token {
                                    Token::Word(name) => Some(name.clone()),
                                    _ => None,
                                }));
                        }
                        ("macro_rules", _) if code.is(at + 1, '!') => {
                            source.macros.extend(code.word(at + 2).map(str::to_owned));
                        }
                        ("include" | "include_str" | "include_bytes" | "include_dir", _)
                            if code.is(at + 1, '!') =>
                        {
                            at = source.include(&code, at);
                            continue;
                        }
                        ("file", _) if code.is(at + 1, '!') => {
                            source.unknown = Some(BY_COMPUTED_PATH);
                        }
                        ("current_dir", _) if code.after_colons(at) => {
                            source.unknown = Some(BY_COMPUTED_PATH);
                        }
                        _ => {}
                    }
                    source.runs_binary |= word.starts_with("cargo_bin");
                    if code.is(at + 1, '!') && !code.is(at + 2, '=') {
                        source.macros_used.insert(word.clone());
                    }
                    if !code.continues_path(at) {
                        let path = code.path(at);
                        if path.len() > 1 {
                            source.paths.push((scope(), path));
                        }
                    }
                }
            }
            at += 1;
        }
        source
    }

    /// Reads string `text` at `at`: a file's path, perhaps.
    fn text(&mut self, code: &Code, at: usize, text: &str) {
        if text.starts_with("CARGO_BIN_EXE_") {
            self.runs_binary = true;
            return;
        }
        if text == "CARGO_MANIFEST_DIR" {
            match code.in_package(at) {
                // The binary Cargo built, by its path.
                Some(read) if inside(read.path.trim_start_matches('/'), "target") => {
                    self.runs_binary = true;
                }
                Some(read) => self.reads.push(read),
                None => self.unknown = Some(BY_COMPUTED_PATH),
            }
            return;
        }
        if text.starts_with("**/") {
            self.unknown = Some(BY_COMPUTED_PATH);
        }
        let (path, whole) = known_start(text);
        let absolute = path.starts_with('/') || path.contains(':');
        if path.is_empty() || absolute || path.contains(char::is_whitespace) {
            return;
        }
        if !whole && !path.contains('/') {
            return;
        }
        let given_to = if at >= 2 && code.is(at - 1, '(') {
            code.word(at - 2)
        } else {
            None
        };
        let opened = matches!(
            given_to,
            Some(
                "read"
                    | "read_to_string"
                    | "read_dir"
                    | "open"
                    | "copy"
                    | "canonicalize"
                    | "current_dir"
                    | "new"
                    | "from"
            )
        );
        let joined = given_to == Some("join");
        self.reads.push(Read {
            from: From::Mentioned { opened, joined },
            path: path.to_owned(),
            whole,
            embedded: false,
        });
    }

    /// Reads the `include…!(…)` at `at`; gives where it ends.
    fn include(&mut self, code: &Code, at: usize) -> usize {
        let open = at + 2;
        let end = code.closing(open);
        let (mut path, mut from, mut whole) = (String::new(), From::File, true);
        let mut i = open + 1;
        if code.word(i) == Some("concat") {
            i += 3;
        }
        while i < end {
            if let Some(text) = code.text(i) {
                match text.strip_prefix("$CARGO_MANIFEST_DIR") {
                    Some(rest) => {
                        from = From::Package;
                        path.push_str(rest);
                    }
                    None => path.push_str(text),
                }
                i += 1;
            } else if code.word(i) == Some("env") && code.text(i + 3) == Some("OUT_DIR") {
                // The build script wrote it, which every test depends on.
                return end;
            } else if code.word(i) == Some("env")
                && code.text(i + 3) == Some("CARGO_MANIFEST_DIR")
                && path.is_empty()
            {
                from = From::Package;
                i += 5;
            } else if code.is(i, ',') || code.is(i, ')') {
                i += 1;
            } else {
                whole = false;
                break;
            }
        }
        if code.word(at) == Some("include") {
            self.unknown = Some("includes another file's code");
        } else if path.is_empty() {
            self.unknown = Some("embeds a file by a computed path");
        }
        self.reads.push(Read {
            from,
            path,
            whole,
            embedded: true,
        });
        end
    }
}

/// `text`, a format's or a glob's too, up to the first thing filled in, and whether that is all
/// of it.
fn known_start(text: &str) -> (&str, bool) {
    text.split_once(['{', '*', '?', '['])
        .map_or((text, true), |(start, _)| (start, false))
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    /// A string's text.
    Text(String),
    Mark(char),
}

struct Code(Vec<Token>);

impl Code {
    fn is(&self, at: usize, mark: char) -> bool {
        self.0.get(at) == Some(&Token::Mark(mark))
    }

    fn word(&self, at: usize) -> Option<&str> {
        match self.0.get(at)? {
            Token::Word(word) => Some(word),
            _ => None,
        }
    }

    fn text(&self, at: usize) -> Option<&str> {
        match self.0.get(at)? {
            Token::Text(text) => Some(text),
            _ => None,
        }
    }

    /// Where the bracket at `open` closes.
    fn closing(&self, open: usize) -> usize {
        let mut depth = 0usize;
        for (at, token) in self.0.iter().enumerate().skip(open) {
            match token {
                Token::Mark('(' | '[' | '{') => depth += 1,
                Token::Mark(')' | ']' | '}') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return at;
                    }
                }
                _ => {}
            }
        }
        self.0.len()
    }

    fn after_colons(&self, at: usize) -> bool {
        at >= 2 && self.is(at - 1, ':') && self.is(at - 2, ':')
    }

    /// Whether the word at `at` isn't the first of its path.
    fn continues_path(&self, at: usize) -> bool {
        self.after_colons(at) && at >= 3 && (self.word(at - 3).is_some() || self.is(at - 3, '>'))
    }

    /// The path that starts at `at`: `a::b::c`.
    fn path(&self, at: usize) -> Vec<String> {
        let mut path = Vec::new();
        let mut at = at;
        while let Some(word) = self.word(at) {
            path.push(word.to_owned());
            if !(self.is(at + 1, ':') && self.is(at + 2, ':')) {
                break;
            }
            at += 3;
        }
        path
    }

    /// Whether the `impl` at `at` starts a block, rather than a type.
    fn starts_item(&self, at: usize) -> bool {
        at == 0
            || matches!(self.0[at - 1], Token::Mark('{' | '}' | ';' | ']'))
            || self.word(at - 1) == Some("unsafe")
    }

    /// Adds the paths of the `use` tree at `at`, after `prefix`, to `paths`: gives its end.
    fn used(&self, at: usize, prefix: &[String], paths: &mut Vec<Vec<String>>) -> usize {
        let mut path = prefix.to_vec();
        let mut at = at;
        loop {
            if self.is(at, ':') {
                at += 1;
            } else if self.is(at, '{') {
                at += 1;
                while at < self.0.len() && !self.is(at, '}') {
                    at = self.used(at, &path, paths).max(at + 1);
                    if self.is(at, ',') {
                        at += 1;
                    }
                }
                return at + 1;
            } else if self.is(at, '*') {
                at += 1;
            } else if self.word(at) == Some("as") {
                at += 2;
            } else if let Some(word) = self.word(at) {
                path.push(word.to_owned());
                at += 1;
            } else {
                paths.push(path);
                return at;
            }
        }
    }

    /// The file that code around `CARGO_MANIFEST_DIR` at `at` names in the package, by
    /// `concat!`, `format!` or `join`; none when it isn't in `env!`.
    fn in_package(&self, at: usize) -> Option<Read> {
        let macro_at = |at: usize, name: &str| {
            at >= 3
                && self.is(at - 1, '(')
                && self.is(at - 2, '!')
                && self.word(at - 3) == Some(name)
        };
        if !macro_at(at, "env") && !macro_at(at, "option_env") {
            return None;
        }
        let start = at - 3;
        let mut next = at + 2;
        let mut read = Read {
            from: From::Package,
            path: String::new(),
            whole: true,
            embedded: false,
        };
        if macro_at(start, "concat") {
            while self.is(next, ',') {
                if let Some(text) = self.text(next + 1) {
                    read.path.push_str(text);
                    next += 1;
                } else if !self.is(next + 1, ')') {
                    read.whole = false;
                    return Some(read);
                }
                next += 1;
            }
        } else if start >= 2 && self.is(start - 1, ',') && macro_at(start - 2, "format") {
            let rest = self.text(start - 2)?.strip_prefix("{}")?;
            let (path, whole) = known_start(rest);
            read.path.push_str(path);
            read.whole = whole;
            if !whole {
                return Some(read);
            }
        }
        loop {
            while self.is(next, ')') || self.is(next, '?') {
                next += 1;
            }
            if !(self.is(next, '.') && self.word(next + 1) == Some("join")) {
                return Some(read);
            }
            read.path.push('/');
            let argument = next + 3 + usize::from(self.is(next + 3, '&'));
            if let Some(text) = self.text(argument) {
                read.path.push_str(text);
                next = argument + 1;
                continue;
            }
            if self.word(argument) == Some("format")
                && let Some(text) = self.text(argument + 3)
            {
                read.path.push_str(known_start(text).0);
            }
            read.whole = false;
            return Some(read);
        }
    }
}

/// Rust source `text`'s words, strings and punctuation, without its comments, numbers,
/// characters and lifetimes.
fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
        } else if rest.starts_with("/*") {
            rest = after_comment(rest);
        } else if c == '"' {
            let (string, after) = string(&rest[1..]);
            found.push(Token::Text(string));
            rest = after;
        } else if c == '\'' {
            rest = after_quote(&rest[1..]);
        } else if c.is_alphanumeric() || c == '_' {
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
            let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
            rest = after;
            let quoted = after.trim_start_matches('#');
            let hashes = after.len() - quoted.len();
            if matches!(word, "r" | "br" | "cr") && quoted.starts_with('"') {
                let close = format!("\"{}", "#".repeat(hashes));
                let (string, after) = quoted[1..].split_once(&close).unwrap_or((&quoted[1..], ""));
                found.push(Token::Text(string.to_owned()));
                rest = after;
            } else if word == "r" && hashes == 1 {
                // A raw name: `r#type`.
                rest = quoted;
            } else if !(matches!(word, "b" | "c") && after.starts_with(['"', '\''])
                || c.is_numeric())
            {
                found.push(Token::Word(word.to_owned()));
            }
        } else {
            if c.is_ascii_punctuation() {
                found.push(Token::Mark(c));
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    found
}

/// What follows the comment `text` starts with, which can hold others.
fn after_comment(text: &str) -> &str {
    let (mut depth, mut at) = (0usize, 0);
    while at < text.len() {
        let rest = &text.as_bytes()[at..];
        if rest.starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if rest.starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return &text[at..];
            }
        } else {
            at += 1;
        }
    }
    ""
}

/// The string whose text `text` starts with, and what follows its closing quote.
fn string(text: &str) -> (String, &str) {
    let mut string = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return (string, &text[at + 1..]),
            '\\' => match chars.next() {
                // The string goes on at the next line's text.
                Some((_, '\n' | '\r')) => {
                    let rest = chars.as_str().trim_start();
                    let (more, after) = self::string(rest);
                    return (string + &more, after);
                }
                Some((_, c)) => string.push(c),
                None => break,
            },
            c => string.push(c),
        }
    }
    (string, "")
}

/// What follows a character (`a'`, `\n'`) or, of a lifetime, its quote.
fn after_quote(text: &str) -> &str {
    let mut chars = text.chars();
    match chars.next() {
        Some('\\') => {
            chars.next();
            chars.as_str().split_once('\'').map_or("", |(_, rest)| rest)
        }
        Some(_) => chars.as_str().strip_prefix('\'').unwrap_or(text),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXIT: &str = "##[error]Process completed with exit code 100.";
    const TIMEOUT: &str = "TIMEOUT [ 300.012s] (7/9) app::ui page_loads";
    const FAIL: &str = "FAIL [   0.412s] (8/9) app::ui page_loads";

    /// A crate whose test `ui::page_loads` uses a helper and the library's `page`, which uses
    /// `text`; `other` is in the library too, and nothing of these names it.
    const APP: &[(&str, &str)] = &[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("Cargo.lock", ""),
        ("build.rs", "fn main() {}"),
        (".cargo/config.toml", ""),
        (".config/nextest.toml", ""),
        (
            ".github/workflows/ci.yml",
            "run: bash scripts/capped.sh cargo nextest run",
        ),
        ("scripts/capped.sh", ". \"$(dirname \"$0\")/limits.sh\""),
        ("scripts/limits.sh", ""),
        ("scripts/release.sh", ""),
        ("docs/guide.md", ""),
        ("ui/app.js", ""),
        ("ui/parts/one.js", ""),
        ("tests/fixtures/page.txt", ""),
        ("tests/data/list.txt", ""),
        (
            "tests/ui.rs",
            "mod common;\nuse app::page::{self, Page};\n#[test]\nfn page_loads() {\n\
             let _ = std::fs::read_to_string(\"tests/data/list.txt\");\n common::start(); }\n\
             #[test]\nfn page_saves() {}\n",
        ),
        (
            "tests/common/mod.rs",
            "pub fn start() { let _ = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\"))\
             .join(\"tests\").join(\"fixtures\"); }",
        ),
        ("tests/docs.rs", "#[test]\nfn links_work() {}\n"),
        (
            "src/lib.rs",
            "pub mod other;\npub mod page;\nmod shown;\nmod text;\n",
        ),
        (
            "src/page.rs",
            "use crate::text;\npub struct Page;\n\
             const APP: &str = include_str!(\"../ui/app.js\");\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn draws() {}\n}\n",
        ),
        ("src/text.rs", "pub fn plain() {}"),
        // It adds a method to `Page` that a test can call without naming this file.
        (
            "src/shown.rs",
            "impl crate::page::Page { pub fn show(&self) {} }",
        ),
        (
            "src/other.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {}\n}\n",
        ),
    ];

    fn log(lines: &[&str]) -> CiLog {
        CiLog::read(&lines.join("\n"), "the failed job's log", 1)
    }

    fn main_ran(tests: &[(&str, &str)]) -> Vec<CiTests> {
        let tests = tests.iter();
        vec![CiTests {
            windows: false,
            tests: tests
                .map(|(t, how)| (t.to_string(), how.to_string()))
                .collect(),
        }]
    }

    fn passed() -> Vec<CiTests> {
        main_ran(&[
            ("ui::page_loads", "ok"),
            ("docs::links_work", "ok"),
            ("lib::page::draws", "ok"),
            ("lib::other::adds", "ok"),
            // Main's run is red for another test.
            ("ui::page_saves", "FAILED"),
        ])
    }

    /// [`decide`] on jobs `test 1`, `test 2`… with these logs, of `APP` with `files` added or
    /// replaced.
    fn decided(
        logs: &[CiLog],
        main: Option<&[CiTests]>,
        changed: &[&str],
        files: &[(&str, &str)],
    ) -> Decision {
        let files: BTreeMap<String, String> = (APP.iter().chain(files))
            .map(|(path, text)| (path.to_string(), text.to_string()))
            .collect();
        let paths = files.keys().cloned().collect();
        let tree = Tree {
            files: &paths,
            read: &|path| files.get(path).cloned(),
        };
        let checks: Vec<FailedCheck> = (1..=logs.len())
            .map(|n| FailedCheck::named(&format!("test {n}")))
            .collect();
        let jobs: Vec<FailedJob<'_>> = (checks.iter().zip(logs))
            .map(|(check, log)| FailedJob {
                check,
                log,
                windows: false,
                main,
            })
            .collect();
        let changed: Vec<String> = changed.iter().map(|file| file.to_string()).collect();
        decide(&jobs, Some(&changed), &tree)
    }

    fn on_change(lines: &[&str], changed: &[&str]) -> Decision {
        decided(&[log(lines)], Some(&passed()), changed, &[])
    }

    fn unrelated(id: &str, timed_out: bool) -> Decision {
        let id = id.to_owned();
        Decision::Unrelated(vec![UnrelatedTest { id, timed_out }])
    }

    fn depends(test: &str, file: &str) -> Decision {
        Decision::Model(Why::DependencyChanged {
            test: test.to_owned(),
            file: file.to_owned(),
        })
    }

    #[test]
    fn a_timed_out_test_looks_unrelated_to_a_change_of_only_ui_files() {
        // The library embeds ui/app.js, so the same test failing otherwise depends on it.
        let ui = ["ui/app.js", "ui/parts/one.js"];
        assert_eq!(
            on_change(&[TIMEOUT, EXIT], &ui),
            unrelated("ui::page_loads", true)
        );
        assert_eq!(
            on_change(&[FAIL, EXIT], &ui),
            depends("ui::page_loads", "ui/app.js")
        );
    }

    #[test]
    fn a_timed_out_test_whose_own_file_the_change_edits_goes_to_the_model() {
        let own = |test: &str, file: &str| {
            Decision::Model(Why::OwnFileChanged {
                test: test.to_owned(),
                file: file.to_owned(),
            })
        };
        assert_eq!(
            on_change(&[TIMEOUT, EXIT], &["ui/app.js", "tests/ui.rs"]),
            own("ui::page_loads", "tests/ui.rs")
        );
        let unit = "TIMEOUT [ 300.012s] (7/9) app page::tests::draws";
        assert_eq!(
            on_change(&[unit, EXIT], &["src/page.rs"]),
            own("lib::page::draws", "src/page.rs")
        );
    }

    #[test]
    fn only_a_test_every_line_says_timed_out_counts_as_timed_out() {
        let listed = "TEST FAILED            ui::page_loads";
        let ui = ["ui/app.js"];
        let both = |lines: &[&str]| {
            let logs = [log(&[TIMEOUT, EXIT]), log(lines)];
            decided(&logs, Some(&passed()), &ui, &[])
        };
        // A job that collects the parts' results lists it without saying how it failed.
        assert_eq!(both(&[listed, EXIT]), unrelated("ui::page_loads", true));
        assert_eq!(both(&[FAIL, EXIT]), depends("ui::page_loads", "ui/app.js"));
        assert_eq!(
            on_change(&[listed, EXIT], &ui),
            depends("ui::page_loads", "ui/app.js")
        );
    }

    #[test]
    fn a_failed_test_looks_unrelated_to_files_it_does_not_depend_on() {
        for changed in [
            "docs/guide.md",
            "ui/parts/one.js",
            "tests/docs.rs",
            "src/other.rs",
            "scripts/release.sh",
        ] {
            assert_eq!(
                on_change(&[FAIL, EXIT], &[changed]),
                unrelated("ui::page_loads", false),
                "{changed}"
            );
        }
        // cargo test names the target before its tests.
        let cargo = [
            "     Running tests/ui.rs (target/debug/deps/ui-0123456789abcdef)",
            "test page_loads ... FAILED",
            EXIT,
        ];
        assert_eq!(
            on_change(&cargo, &["docs/guide.md"]),
            unrelated("ui::page_loads", false)
        );
    }

    #[test]
    fn a_change_of_anything_a_failed_test_depends_on_goes_to_the_model() {
        for changed in [
            "src/page.rs",             // a module its file uses
            "src/lib.rs",              // the module that declares it
            "src/text.rs",             // a module that one uses
            "src/shown.rs",            // a method of a type it uses
            "tests/common/mod.rs",     // a shared helper
            "ui/app.js",               // embedded
            "tests/fixtures/page.txt", // in a folder the helper reads
            "tests/data/list.txt",     // read by the test
            "Cargo.toml",
            "Cargo.lock",
            "build.rs",
            ".cargo/config.toml",
            ".config/nextest.toml",
            ".github/workflows/ci.yml",
            "scripts/capped.sh", // run by the workflow
            "scripts/limits.sh", // run by that script
        ] {
            let decision = on_change(&[FAIL, EXIT], &["docs/guide.md", changed]);
            assert_eq!(decision, depends("ui::page_loads", changed));
        }
        // A test that runs the crate's binary depends on what the binary uses.
        let runs = "#[test]\nfn links_work() { run(env!(\"CARGO_BIN_EXE_app\")); }";
        let files = [
            ("tests/docs.rs", runs),
            ("src/main.rs", "fn main() { app::other::go(); }"),
        ];
        let failed = log(&["FAIL [   0.412s] app::docs links_work", EXIT]);
        assert_eq!(
            decided(&[failed], Some(&passed()), &["src/other.rs"], &files),
            depends("docs::links_work", "src/other.rs")
        );
    }

    #[test]
    fn a_change_in_a_folder_a_failed_test_reads_by_a_variable_or_a_glob_goes_to_the_model() {
        let on = |read: &str| {
            let test = format!("#[test]\nfn links_work() {{ {read} }}\n");
            let failed = log(&["FAIL [   0.412s] app::docs links_work", EXIT]);
            let files = [("tests/docs.rs", test.as_str())];
            decided(&[failed], Some(&passed()), &["docs/guide.md"], &files)
        };
        let docs = depends("docs::links_work", "docs/guide.md");
        for read in [
            "for dir in [\"docs\", \"ui\"] { list(dir); }",
            "let dir = \"docs\"; std::fs::read_dir(dir);",
            "glob(\"docs/**/*.md\");",
            "glob(\"docs/gu?de.md\");",
            "glob(\"docs/[a-z]*.md\");",
        ] {
            assert_eq!(on(read), docs, "{read}");
        }
        let anywhere = on("glob(\"**/*.md\");");
        assert!(
            matches!(anywhere, Decision::Model(Why::DependencyUnknown { .. })),
            "{anywhere:?}"
        );
        for read in [
            "list(\"tests\");",
            "glob(\"tests/data/*.txt\");",
            "scratch().join(\"docs\");",
        ] {
            assert_eq!(on(read), unrelated("docs::links_work", false), "{read}");
        }
    }

    #[test]
    fn a_dependency_that_cannot_be_worked_out_goes_to_the_model_unless_the_test_timed_out() {
        let crate_of_its_own = "vendor/dep/src/lib.rs";
        for (why, text) in [
            (
                "a computed path",
                "fn root() -> &'static Path { Path::new(env!(\"CARGO_MANIFEST_DIR\")) }",
            ),
            ("a computed embed", "const A: &str = include_str!($file);"),
            ("a module without a file", "mod gone;"),
            ("a script", "fn run() { node(\"ui/parts/one.js\"); }"),
            ("another crate", ""),
        ] {
            let test = format!("{text}\n#[test]\nfn page_loads() {{}}\n");
            let files = [
                ("tests/ui.rs", test.as_str()),
                ("vendor/dep/Cargo.toml", "[package]\nname = \"dep\"\n"),
                (crate_of_its_own, ""),
            ];
            let changed = if text.is_empty() {
                crate_of_its_own
            } else {
                "docs/guide.md"
            };
            let on = |line| decided(&[log(&[line, EXIT])], Some(&passed()), &[changed], &files);
            assert!(
                matches!(on(FAIL), Decision::Model(Why::DependencyUnknown { .. })),
                "{why}: {:?}",
                on(FAIL)
            );
            assert_eq!(on(TIMEOUT), unrelated("ui::page_loads", true), "{why}");
        }
    }

    #[test]
    fn a_test_that_did_not_pass_on_mains_latest_run_goes_to_the_model() {
        let on = |main: Option<&[CiTests]>| {
            decided(&[log(&[TIMEOUT, EXIT])], main, &["docs/guide.md"], &[])
        };
        let not_passed = |main: &[CiTests]| match on(Some(main)) {
            Decision::Model(Why::NotPassedOnMain { test, how }) => {
                assert_eq!(test, "ui::page_loads");
                how
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(
            not_passed(&main_ran(&[("ui::page_loads", "FAILED")])),
            "FAILED"
        );
        assert_eq!(
            not_passed(&main_ran(&[("ui::page_loads", "ignored")])),
            "ignored"
        );
        let absent = "it isn't among the tests that ran";
        assert_eq!(not_passed(&main_ran(&[("ui::page_saves", "ok")])), absent);
        assert_eq!(not_passed(&[]), absent);
        // It passed there on Windows only, and this job ran on Linux.
        let mut windows = passed();
        windows[0].windows = true;
        assert_eq!(not_passed(&windows), absent);
        let mut both = passed();
        both.extend(main_ran(&[("ui::page_loads", "FAILED")]));
        assert_eq!(not_passed(&both), "FAILED");
        let job = "test 1".to_owned();
        assert_eq!(on(None), Decision::Model(Why::MainUnread { job }));
    }

    #[test]
    fn a_log_that_does_not_account_for_the_whole_failure_goes_to_the_model() {
        let docs = ["docs/guide.md"];
        let why = |logs: &[CiLog]| match decided(logs, Some(&passed()), &docs, &[]) {
            Decision::Model(why) => why,
            Decision::Unrelated(tests) => panic!("{tests:?}"),
        };
        let job = || "test 1".to_owned();
        let compile = ["error[E0425]: cannot find value `x` in this scope", EXIT];
        assert_eq!(why(&[log(&compile)]), Why::CompileError { job: job() });
        let compile = [TIMEOUT, EXIT, "error: could not compile `app`", EXIT];
        assert_eq!(why(&[log(&compile)]), Why::CompileError { job: job() });
        assert_eq!(
            why(&[log(&["Diff in src/lib.rs:1:", EXIT])]),
            Why::NoNamedTest { job: job() }
        );
        assert_eq!(why(&[log(&[TIMEOUT])]), Why::LogCut { job: job() });
        for unread in [
            CiLog::from_report("  TEST FAILED            ui::page_loads\n"),
            CiLog::read_kept(&[TIMEOUT, EXIT].join("\n"), false, true),
        ] {
            assert_eq!(why(&[unread]), Why::LogUnread { job: job() });
        }
        for lines in [
            // A step that fails after the tests' step.
            [TIMEOUT, EXIT, "npm run lint", EXIT],
            [TIMEOUT, "GATE FAILED clippy", EXIT, ""],
            [
                TIMEOUT,
                "test src/page.rs - page (line 3) ... FAILED",
                EXIT,
                "",
            ],
            [
                TIMEOUT,
                "##[error]No files were found with the provided path",
                EXIT,
                "",
            ],
            // GitHub stopped the step, so other tests may not have run.
            [
                TIMEOUT,
                "##[error]The action 'Tests' has timed out after 50 minutes.",
                "",
                "",
            ],
        ] {
            let why = why(&[log(&lines)]);
            assert!(
                matches!(why, Why::OtherFailure { .. }),
                "{lines:?}: {why:?}"
            );
        }
        // One such job is enough, whatever the other says.
        let logs = [log(&[TIMEOUT, EXIT]), log(&["npm run lint", EXIT])];
        assert_eq!(
            why(&logs),
            Why::NoNamedTest {
                job: "test 2".to_owned()
            }
        );
    }

    #[test]
    fn a_change_whose_files_could_not_be_read_whole_goes_to_the_model() {
        let (check, log) = (FailedCheck::named("test"), log(&[TIMEOUT, EXIT]));
        let main = passed();
        let job = FailedJob {
            check: &check,
            log: &log,
            windows: false,
            main: Some(&main),
        };
        let tree = Tree {
            files: &BTreeSet::new(),
            read: &|_| None,
        };
        for changed in [None, Some(&[][..])] {
            assert_eq!(
                decide(std::slice::from_ref(&job), changed, &tree),
                Decision::Model(Why::ChangeUnread)
            );
        }
    }

    #[test]
    fn a_failed_test_whose_file_cannot_be_told_goes_to_the_model() {
        let unknown = |line: &str, test: &str, files: &[(&str, &str)]| {
            let main = main_ran(&[(test, "ok")]);
            let decision = decided(
                &[log(&[line, EXIT])],
                Some(&main),
                &["docs/guide.md"],
                files,
            );
            let test = test.to_owned();
            assert_eq!(decision, Decision::Model(Why::OwnFileUnknown { test }));
        };
        unknown(
            "TIMEOUT [ 300.012s] app::ui made_by_a_macro",
            "ui::made_by_a_macro",
            &[],
        );
        unknown("test page_loads ... FAILED", "page_loads", &[]);
        // Evidence ids leave out `tests`, so these two share one.
        let twice = "#[test]\nfn draws() {}\n#[cfg(test)]\nmod tests { #[test]\nfn draws() {} }";
        let timeout = "TIMEOUT [ 300.012s] app page::tests::draws";
        unknown(timeout, "lib::page::draws", &[("src/page.rs", twice)]);
    }

    #[test]
    fn related_and_unrelated_failures_together_go_to_the_model_with_both_named() {
        let other = "FAIL [   0.100s] app other::tests::adds";
        let decision = on_change(&[TIMEOUT, other, EXIT], &["src/other.rs"]);
        let Decision::Model(why) = decision else {
            panic!("{decision:?}");
        };
        assert_eq!(
            why,
            Why::Mixed {
                related: vec!["lib::other::adds".to_owned()],
                unrelated: vec!["ui::page_loads".to_owned()],
            }
        );
        assert_eq!(
            why.to_string(),
            "`lib::other::adds` may have failed for the change, though `ui::page_loads` didn't"
        );
    }
}
