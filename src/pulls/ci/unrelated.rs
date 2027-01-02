//! Whether a pull request's failed CI looks unrelated to its change (#4664), from what was read
//! of it: [`decide`] asks GitHub nothing. It says so only when every failed job's log names every
//! failure, each of those tests passed on main's latest finished run of the same workflow, the
//! change leaves alone the test's own file and all the test depends on ([`Graph`]). A test that
//! timed out may depend on something that can't be told, on changed files that the crate only
//! mentions, or on those of `ui/` that it only embeds, but never on another crate that changed.
//! Anything else it can't tell goes to the model.
//! [`super::unrelated_rerun`] acts on it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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

const NOT_REPORTED: &str = "its evidence reports don't say how the test went";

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
        NOT_REPORTED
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
    graphs: BTreeMap<String, (Manifest, OnceCell<Graph<'a>>)>,
}

impl<'a> Packages<'a> {
    fn of(tree: &'a Tree<'a>) -> Self {
        let graphs = tree
            .files
            .iter()
            .filter(|file| file_name(file) == "Cargo.toml")
            .map(|file| {
                let package = folder(file);
                let manifest = Manifest::of(tree, package);
                (package.to_owned(), (manifest, OnceCell::new()))
            })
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
            for (package, (manifest, graph)) in &self.graphs {
                if manifest.targets.iter().any(|t| t.id == target) {
                    let graph = graph.get_or_init(|| Graph::of(self.tree, package, manifest));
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
        let on = |file: &String| Why::DependencyChanged {
            test: test(),
            file: file.clone(),
        };
        if let Some(file) = changed.iter().find(|f| self.for_every_test(graph, f)) {
            return Err(on(file));
        }
        let unknown = graph.depends_on(own, changed, timed_out).map_err(on)?;
        let other = self.another_crate(&graph.package, changed);
        // A timeout excuses what isn't known, never what is known to have changed.
        if timed_out {
            return other.map_or(Ok(()), |file| Err(on(file)));
        }
        match unknown.or_else(|| Some(format!("{} is another crate's", other?))) {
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
    fn another_crate<'c>(&self, package: &str, changed: &'c [String]) -> Option<&'c String> {
        changed.iter().find(|file| {
            self.package_of(file).is_some_and(|other| {
                other != package && (!inside(package, other) || file.ends_with(".rs"))
            })
        })
    }
}

/// The target of `package`, as evidence ids name it, that Cargo finds at `file` by itself.
fn usual_target<'f>(package: &str, file: &'f str) -> Option<&'f str> {
    let parts: Vec<&str> = within(file, package)?.split('/').collect();
    match parts[..] {
        ["src", "lib.rs"] => Some("lib"),
        ["src", "main.rs"] | ["src", "bin", _, "main.rs"] => Some("bin"),
        ["src", "bin", file] => file.ends_with(".rs").then_some("bin"),
        ["tests", file] => file.strip_suffix(".rs"),
        ["tests", name, "main.rs"] => Some(name),
        _ => None,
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
    /// What its manifest doesn't tell of these.
    unknown: Option<String>,
    targets: Vec<Target>,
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
    /// The module whose file has this one's text, by `include!`.
    includer: Option<usize>,
    /// Something in it that can't be followed.
    unknown: Option<String>,
}

/// The most modules a [`Graph`] holds: files that each declare the next one twice double them at
/// every level.
const MAX_MODULES: usize = 4096;

impl<'a> Graph<'a> {
    fn of(tree: &'a Tree<'a>, package: &str, manifest: &Manifest) -> Self {
        let mut targets = manifest.targets.clone();
        targets.extend(manifest.build.clone().map(|root| Target {
            id: String::new(),
            root,
        }));
        let mut graph = Self {
            tree,
            package: package.to_owned(),
            library: manifest.library.clone(),
            build: manifest.build.clone(),
            unknown: manifest.unknown.clone(),
            targets,
            modules: Vec::new(),
            paths: BTreeMap::new(),
        };
        for target in 0..graph.targets.len() {
            let root = graph.targets[target].root.clone();
            graph.add(target, Vec::new(), root, true, &[]);
        }
        graph
    }

    /// Adds `file` as the module at `path` of `target`, and the modules it declares. `owner`
    /// says those are in its own folder, not one named after it. `above` has the files of the
    /// modules it is in.
    fn add(
        &mut self,
        target: usize,
        path: Vec<String>,
        file: String,
        owner: bool,
        above: &[String],
    ) -> usize {
        let above = [above, std::slice::from_ref(&file)].concat();
        let text = (self.tree.read)(&file);
        let mut unknown = text.is_none().then(|| format!("{file} can't be read"));
        let source = Source::of(&text.unwrap_or_default(), false);
        let index = self.modules.len();
        let declared = source.declared.clone();
        let includes = source.includes.clone();
        if source.calls_elsewhere && !includes.is_empty() {
            unknown.get_or_insert_with(|| format!("{file} {BY_COMPUTED_PATH}"));
        }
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
            includer: None,
            unknown: None,
        });
        let mut children = Vec::new();
        for (scope, included, _) in includes {
            let included = resolved(folder(&file), &included);
            let Some(included) = included.filter(|file| self.tree.files.contains(file)) else {
                unknown.get_or_insert_with(|| format!("{file} {BY_INCLUDE}"));
                continue;
            };
            let path = [path.as_slice(), &scope].concat();
            if self.endless(&included, &path, &above) {
                continue;
            }
            // Modules it declares are in its own folder.
            let child = self.add(target, path, included, true, &above);
            children.push(child);
            let child = &mut self.modules[child];
            child.includer = Some(index);
            // What it calls can be a name that the other file imports.
            if child.source.calls_elsewhere {
                let file = &child.file;
                (child.unknown).get_or_insert_with(|| format!("{file} {BY_COMPUTED_PATH}"));
            }
        }
        for module in declared {
            let name = &module.name;
            let mut found = false;
            for (file, owner) in module.files(&file, owner) {
                if !self.tree.files.contains(&file) {
                    continue;
                }
                found = true;
                let name = std::slice::from_ref(name);
                let path = [path.as_slice(), &module.scope, name].concat();
                if self.endless(&file, &path, &above) {
                    continue;
                }
                children.push(self.add(target, path, file, owner, &above));
            }
            if !found {
                unknown.get_or_insert_with(|| format!("module {name} of {file} has no file"));
            }
        }
        self.modules[index].children = children;
        self.modules[index].unknown = unknown;
        index
    }

    /// Whether `file`, at `path` in the files `above`, is in itself or one module too many, which
    /// leaves what the package depends on unknown.
    fn endless(&mut self, file: &String, path: &[String], above: &[String]) -> bool {
        // Only a `cfg` that is off lets a file that declares itself build.
        let endless = above.contains(file) || path.len() > 32 || self.modules.len() >= MAX_MODULES;
        if endless {
            self.unknown.get_or_insert_with(|| {
                format!("the modules in {file} are too many, or in themselves")
            });
        }
        endless
    }

    /// The modules whose file has the test of evidence target `target` named `name`, one for
    /// each such test.
    fn find(&self, target: &str, name: &str) -> Vec<usize> {
        let function = name.rsplit("::").next().unwrap_or(name);
        let mut found = Vec::new();
        for (index, module) in self.modules.iter().enumerate() {
            if self.targets[module.target].id != target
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
                        .position(|target| target.id == "lib")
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
    /// what can't be told of its dependencies, if anything. If it `timed_out`, changed files that
    /// are only mentioned don't count, nor do those of `ui/` that are only embedded. A path that
    /// `join` is given is only mentioned too, unless it is in the test's own file: what it is
    /// joined to can't be told, and a crate can join it to the folder of another repository.
    fn depends_on<'c>(
        &self,
        own: usize,
        changed: &'c [String],
        timed_out: bool,
    ) -> Result<Option<String>, &'c String> {
        let is_binary = |i: &usize| {
            let m = &self.modules[*i];
            m.path.is_empty() && self.targets[m.target].id == "bin"
        };
        let mut next = vec![own];
        next.extend(
            (0..self.modules.len()).filter(|i| Some(&self.modules[*i].file) == self.build.as_ref()),
        );
        let mut seen = BTreeSet::new();
        let mut unknown = self.unknown.clone();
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
            let read = self.reads(module, changed, timed_out, index == own)?;
            unknown = unknown.or_else(|| module.unknown.clone()).or(read);
            next.extend(&module.children);
            next.extend(module.includer);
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
    /// `own` says that the test is in it.
    fn reads<'c>(
        &self,
        module: &Module,
        changed: &'c [String],
        timed_out: bool,
        own: bool,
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
            // A text that nothing opens may be no path at all, or one in another folder.
            let guessed = matches!(
                read.from,
                From::Mentioned { opened: false, joined } if !(joined && own)
            );
            let excused = |f: &str| {
                let ui = || within(f, &self.package).is_some_and(|rest| rest.starts_with("ui/"));
                timed_out && (guessed || (read.embedded && !f.ends_with(".rs") && ui()))
            };
            if let Some(file) = changed.iter().find(|f| covers(f) && !excused(f)) {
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

/// A target of a package.
#[derive(Debug, Clone)]
struct Target {
    /// As evidence ids name it: `lib`, `bin` for every binary, or an integration test's name.
    /// Empty for the build script.
    id: String,
    root: String,
}

/// What a package's `Cargo.toml` says that its source depends on.
struct Manifest {
    /// The library's name in a `use`.
    library: String,
    /// The build script's file.
    build: Option<String>,
    targets: Vec<Target>,
    /// What can't be told of these.
    unknown: Option<String>,
}

/// A `[[bin]]`, a `[[test]]` or the `[lib]` of a manifest.
#[derive(Default)]
struct Given {
    kind: String,
    name: Option<String>,
    path: Option<String>,
}

impl Manifest {
    fn of(tree: &Tree<'_>, package: &str) -> Self {
        let at = |path: &str| resolved(package, path).unwrap_or_default();
        let exists = |file: &String| tree.files.contains(file);
        let manifest = at("Cargo.toml");
        let text = (tree.read)(&manifest);
        let mut unknown = text.is_none().then(|| format!("{manifest} can't be read"));
        let mut name = None;
        let mut build = Some("build.rs".to_owned());
        let mut lib = Given {
            kind: "lib".to_owned(),
            ..Given::default()
        };
        let mut given: Vec<Given> = Vec::new();
        let mut section = Vec::new();
        for statement in statements(&text.unwrap_or_default()) {
            if let [Toml::Mark('['), rest @ ..] = &statement[..] {
                section = names(rest);
                if let ([Toml::Mark('['), ..], [kind]) = (rest, &section[..])
                    && matches!(kind.as_str(), "bin" | "test")
                {
                    given.push(Given {
                        kind: kind.clone(),
                        ..Given::default()
                    });
                }
                continue;
            }
            let equals = statement.iter().position(|t| *t == Toml::Mark('='));
            let (key, value) = statement.split_at(equals.unwrap_or(statement.len()));
            let key = [section.clone(), names(key)].concat();
            let key: Vec<&str> = key.iter().map(String::as_str).collect();
            let text = match value {
                [_, Toml::Text(text)] => Some(text.clone()),
                _ => None,
            };
            let mut told = text.is_some();
            match (&key[..], given.last_mut()) {
                (["package", "name"], _) => name = text,
                (["lib", "name"], _) => lib.name = text,
                (["lib", "path"], _) => lib.path = text,
                (["bin" | "test", "name"], Some(target)) => target.name = text,
                (["bin" | "test", "path"], Some(target)) => target.path = text,
                (["package", "build"], _) => match value {
                    [_, Toml::Word(word)] if word == "false" => (build, told) = (None, true),
                    [_, Toml::Word(word)] if word == "true" => told = true,
                    _ => build = text,
                },
                // All of it in one value, such as an inline table.
                (["package" | "lib" | "bin" | "test"], _) => told = false,
                _ => told = true,
            }
            if !told {
                let key = key.join(".");
                unknown.get_or_insert_with(|| format!("{key} of {manifest} can't be read"));
            }
        }

        let mut targets: Vec<Target> = (tree.files.iter())
            .filter_map(|file| {
                let id = usual_target(package, file)?.to_owned();
                let root = file.clone();
                Some(Target { id, root })
            })
            .collect();
        let library = lib.name.clone();
        if lib.name.is_some() || lib.path.is_some() {
            given.push(lib);
        }
        for Given { kind, name, path } in given {
            let name = name.unwrap_or_default();
            let found = if let Some(path) = path {
                let (id, root) = (if kind == "test" { &name } else { &kind }, at(&path));
                // It takes the place of the one Cargo would find by itself.
                targets.retain(|t| t.root != root && (kind == "bin" || t.id != *id));
                let found = exists(&root);
                let id = id.clone();
                targets.push(Target { id, root });
                found
            } else if kind == "bin" {
                let named = [
                    format!("src/bin/{name}.rs"),
                    format!("src/bin/{name}/main.rs"),
                ];
                exists(&at("src/main.rs")) || named.iter().any(|root| exists(&at(root)))
            } else {
                let id = if kind == "test" { &name } else { &kind };
                targets.iter().any(|t| t.id == *id)
            };
            if !found {
                unknown.get_or_insert_with(|| {
                    format!("the file of {kind} target {name} of {manifest} can't be told")
                });
            }
        }
        let library = library.or_else(|| Some(name?.replace('-', "_")));
        if library.is_none() {
            unknown.get_or_insert_with(|| format!("{manifest} doesn't name its package"));
        }
        Self {
            library: library.unwrap_or_default(),
            build: build.map(|build| at(&build)).filter(exists),
            targets,
            unknown,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Toml {
    /// A bare key, or a value without quotes.
    Word(String),
    Text(String),
    Mark(char),
}

/// The headers and settings of TOML `text`, without its comments.
fn statements(text: &str) -> Vec<Vec<Toml>> {
    let (mut found, mut statement) = (Vec::new(), Vec::new());
    let mut depth = 0usize;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let mut quotes = ["\"\"\"", "'''", "\"", "'"].into_iter();
        if let Some(quote) = quotes.find(|quote| rest.starts_with(quote)) {
            let (string, read, after) = toml_string(&rest[quote.len()..], quote);
            statement.push(Toml::Text(string));
            if !read {
                // It is no value on its own then.
                statement.push(Toml::Mark('\\'));
            }
            rest = after;
            continue;
        }
        if c == '#' {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
            continue;
        }
        let end = rest.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-'));
        let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
        if !word.is_empty() {
            statement.push(Toml::Word(word.to_owned()));
            rest = after;
            continue;
        }
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            '\n' if depth == 0 => found.push(std::mem::take(&mut statement)),
            _ => {}
        }
        if !c.is_whitespace() {
            statement.push(Toml::Mark(c));
        }
        rest = &rest[c.len_utf8()..];
    }
    found.push(statement);
    found.retain(|statement| !statement.is_empty());
    found
}

/// The TOML string that `text` starts with, up to `quote`; whether each escape in it was read;
/// and what follows it.
fn toml_string<'t>(text: &'t str, quote: &str) -> (String, bool, &'t str) {
    let (mut string, mut read, mut rest) = (String::new(), true, text);
    while !rest.starts_with(quote) {
        let mut chars = rest.chars();
        match chars.next() {
            Some('\\') if quote.starts_with('"') => match chars.next() {
                Some(c @ ('\\' | '"')) => string.push(c),
                _ => read = false,
            },
            Some(c) => string.push(c),
            None => return (string, false, ""),
        }
        rest = chars.as_str();
    }
    (string, read, &rest[quote.len()..])
}

/// The parts of a TOML key or header.
fn names(tokens: &[Toml]) -> Vec<String> {
    let names = tokens.iter().filter_map(|token| match token {
        Toml::Word(name) | Toml::Text(name) => Some(name.clone()),
        Toml::Mark(_) => None,
    });
    names.collect()
}

/// A folder that inline modules look for their modules' files in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Directory {
    path: String,
    /// It starts from the source file's own folder, as the outermost of the inline modules has
    /// a `path` attribute, not from the folder of the file's modules.
    beside: bool,
}

/// The most folders followed for one inline module.
const MAX_DIRECTORIES: usize = 64;

/// Each folder that the inline module `name` may have in those of the module it is in, by its
/// `path` attributes `given`, each with whether it is conditional: the first that applies gives
/// it, or else its name does.
fn directories(parents: &[Directory], name: &str, given: &[(String, bool)]) -> Vec<Directory> {
    let sure = given.iter().position(|(_, conditional)| !conditional);
    let given = &given[..sure.map_or(given.len(), |at| at + 1)];
    let own = sure.is_none().then_some((name, false));
    let mut found = Vec::new();
    for parent in parents {
        let given = given.iter().map(|(dir, _)| (dir.as_str(), true));
        for (dir, beside) in given.chain(own) {
            let directory = if parent.path.is_empty() {
                Directory {
                    path: dir.to_owned(),
                    beside,
                }
            } else {
                Directory {
                    path: format!("{}/{dir}", parent.path),
                    beside: parent.beside,
                }
            };
            if found.len() < MAX_DIRECTORIES && !found.contains(&directory) {
                found.push(directory);
            }
        }
    }
    found
}

/// A module declared without its body: `mod name;`.
#[derive(Debug, Clone)]
struct Declared {
    scope: Vec<String>,
    /// Each folder the inline modules it is in may have.
    directories: Vec<Directory>,
    name: String,
    /// The files its `path` attributes give.
    paths: Vec<String>,
    /// Its usual file counts too: it has no such attribute, or only on some systems.
    maybe: bool,
    /// Whether it is built, or from which file, depends on a `cfg` that can't be told.
    uncertain: bool,
}

impl Declared {
    /// Roots, explicit paths and mod.rs own their folder. An ordinary name.rs
    /// looks for its children in name/, but still reads #[path] beside itself.
    fn files(&self, file: &str, owner: bool) -> Vec<(String, bool)> {
        let mut files: Vec<(String, bool)> = Vec::new();
        for directory in &self.directories {
            let home = if owner || directory.beside {
                folder(file)
            } else {
                file.strip_suffix(".rs").unwrap_or(file)
            };
            let Some(home) = module_file(home, &directory.path) else {
                continue;
            };
            let from = if self.scope.is_empty() {
                folder(file)
            } else {
                &home
            };
            let paths = self.paths.iter();
            let mut here: Vec<_> = paths
                .filter_map(|path| Some((module_file(from, path)?, true)))
                .collect();
            if self.maybe {
                let name = &self.name;
                here.extend(resolved(&home, &format!("{name}.rs")).map(|file| (file, false)));
                here.extend(resolved(&home, &format!("{name}/mod.rs")).map(|file| (file, true)));
            }
            for file in here {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        files
    }
}

fn module_file(from: &str, path: &str) -> Option<String> {
    if path.starts_with(['/', '\\']) || path.contains(':') {
        return None;
    }
    resolved(from, path)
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
    /// Each Rust file it includes, by its path from this one's folder, with the inline module
    /// that does, and whether a `cfg` that can't be told decides it.
    includes: Vec<(Vec<String>, String, bool)>,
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
    /// It calls a function named like one that reads files, which it neither has nor imports.
    calls_elsewhere: bool,
    unknown: Option<&'static str>,
}

const BY_COMPUTED_PATH: &str = "reads files by computed paths";
const BY_INCLUDE: &str = "includes another file's code";
const BY_ANOTHER_NAME: &str = "gives what reads files or runs programs another name";
const BY_A_PROGRAM: &str = "runs another program, which can read any file";

impl Source {
    /// For local test selection only the modules and includes matter. CI must
    /// also follow dependencies for configurations other than this worker's.
    fn of(text: &str, local_tests: bool) -> Self {
        let code = Code(tokens(text));
        let mut source = Self::default();
        let mut mods: Vec<(String, usize, Vec<Directory>)> = Vec::new();
        let mut depth = 0usize;
        // The `path` attributes before the next item, and whether each is conditional.
        let mut files: Vec<(String, bool)> = Vec::new();
        let mut disabled = false;
        // Whether a `cfg` that can't be told is on the next item, and the depth of the outermost
        // module (0: the file) that has one.
        let (mut uncertain, mut uncertain_from) = (false, None);
        // What it calls by names that a glob import may give, and whether it has one.
        let (mut called, mut globs) = (BTreeSet::new(), false);
        let mut at = 0;
        while at < code.0.len() {
            let scope = || {
                mods.iter()
                    .map(|(name, _, _)| name.clone())
                    .collect::<Vec<_>>()
            };
            if matches!(code.0[at], Token::Mark('{' | '}' | ';')) {
                (disabled, uncertain) = (false, false);
            }
            match &code.0[at] {
                Token::Mark('{') => {
                    depth += 1;
                    files.clear();
                }
                Token::Mark('}') => {
                    if mods.last().is_some_and(|(_, opened, _)| *opened == depth) {
                        mods.pop();
                        uncertain_from = uncertain_from.filter(|from| *from != depth);
                    }
                    depth = depth.saturating_sub(1);
                    files.clear();
                }
                Token::Mark(';') => files.clear(),
                Token::Mark('#') => {
                    let inner = code.is(at + 1, '!');
                    let open = at + 1 + usize::from(inner);
                    if code.is(open, '[') {
                        let end = code.closing(open);
                        if code.word(open + 1) == Some("cfg_attr")
                            && code.active(open + 3, local_tests) == Some(false)
                        {
                            at = end + 1;
                            continue;
                        }
                        let (built, given) = code.attribute(open + 1, local_tests);
                        if built == Some(false) && inner {
                            if depth == 0 {
                                return Self::default();
                            }
                            // None of the block it is in is built.
                            at = code.block_end(end + 1);
                            continue;
                        }
                        disabled |= built == Some(false);
                        uncertain |= built.is_none();
                        if inner && built != Some(true) {
                            uncertain_from.get_or_insert(depth);
                        }
                        files.extend(given);
                        for i in open + 1..end {
                            let Some(text) = code.text(i) else {
                                continue;
                            };
                            let file = code.is(i - 1, '=') && code.word(i - 2) == Some("path");
                            if !file && text.contains("::") {
                                // As serde's `with = "crate::times"` names one.
                                let path = text.split("::").map(str::to_owned).collect();
                                source.paths.push((scope(), path));
                            }
                        }
                    }
                }
                Token::Mark(_) => {}
                Token::Text(_) if local_tests => {}
                Token::Text(text) => source.text(&code, at, text),
                Token::Word(word) => {
                    let next = code.word(at + 1);
                    let folders = || {
                        mods.last().map_or_else(
                            || vec![Directory::default()],
                            |(_, _, folders)| folders.clone(),
                        )
                    };
                    match (word.as_str(), next) {
                        ("mod", Some(_)) if disabled && code.is(at + 2, '{') => {
                            at = code.closing(at + 2) + 1;
                            files.clear();
                            disabled = false;
                            continue;
                        }
                        ("mod" | "include", _) if disabled => {}
                        // What a macro's body declares isn't there until something calls it.
                        ("macro_rules", _) if local_tests && code.is(at + 1, '!') => {
                            at = code.closing(at + 3) + 1;
                            files.clear();
                            (disabled, uncertain) = (false, false);
                            continue;
                        }
                        ("mod", Some(name)) if code.is(at + 2, ';') => {
                            source.declared.push(Declared {
                                scope: scope(),
                                directories: folders(),
                                name: name.to_owned(),
                                maybe: files.iter().all(|(_, conditional)| *conditional),
                                uncertain: uncertain
                                    || uncertain_from.is_some()
                                    || files.iter().any(|(_, conditional)| *conditional),
                                paths: files.drain(..).map(|(file, _)| file).collect(),
                            });
                        }
                        ("mod", Some(name)) if code.is(at + 2, '{') => {
                            depth += 1;
                            if std::mem::take(&mut uncertain)
                                || files.iter().any(|(_, conditional)| *conditional)
                            {
                                uncertain_from.get_or_insert(depth);
                            }
                            let folders = directories(&folders(), name, &files);
                            mods.push((name.to_owned(), depth, folders));
                            let path = mods.iter().map(|(name, _, _)| name.clone()).collect();
                            source.inline.push(path);
                            files.clear();
                            at += 3;
                            continue;
                        }
                        ("include", _) if code.is(at + 1, '!') => {
                            let uncertain = uncertain || uncertain_from.is_some();
                            at = source.include(&code, at, scope(), uncertain);
                            continue;
                        }
                        _ if local_tests => {
                            at += 1;
                            continue;
                        }
                        ("use", _) if !code.is(at + 1, '<') => {
                            let mut used = Used::default();
                            at = code.used(at + 1, &[], &mut used);
                            if used.hides_reads() {
                                source.unknown = Some(BY_ANOTHER_NAME);
                            }
                            globs |= !used.globs.is_empty();
                            let scope = scope();
                            let paths = used.paths.into_iter().map(|path| (scope.clone(), path));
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
                        ("include_str" | "include_bytes" | "include_dir", _)
                            if code.is(at + 1, '!') =>
                        {
                            at = source.include(&code, at, scope(), false);
                            continue;
                        }
                        ("file", _) if code.is(at + 1, '!') => {
                            source.unknown = Some(BY_COMPUTED_PATH);
                        }
                        ("current_dir", _) if code.after_colons(at) => {
                            source.unknown = Some(BY_COMPUTED_PATH);
                        }
                        ("new", _) if code.runs_another(at) => {
                            source.unknown = Some(BY_A_PROGRAM);
                        }
                        (name, _) if code.opens(at, || true) && !code.told_path(at + 1) => {
                            if code.opens(at, || source.imports_from_fs(name)) {
                                source.unknown = Some(BY_COMPUTED_PATH);
                            } else {
                                called.insert(name.to_owned());
                            }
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
        source.calls_elsewhere = !called.is_subset(&source.functions);
        if globs && source.calls_elsewhere {
            source.unknown = Some(BY_COMPUTED_PATH);
        }
        source
    }

    fn imports_from_fs(&self, name: &str) -> bool {
        let mut paths = self.paths.iter();
        paths.any(|(_, path)| matches!(&path[..], [.., fs, last] if fs == "fs" && last == name))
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

    /// Reads the `include…!(…)` at `at`, in inline module `scope`; gives where it ends.
    /// `uncertain` says that a `cfg` that can't be told decides it.
    fn include(&mut self, code: &Code, at: usize, scope: Vec<String>, uncertain: bool) -> usize {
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
            if whole && matches!(from, From::File) && path.ends_with(".rs") {
                self.includes.push((scope, path.clone(), uncertain));
            } else {
                self.unknown = Some(BY_INCLUDE);
            }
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

/// The Rust files that `text`, the source in `file`, includes by `include!`: each one's path, from
/// where `file`'s starts, with the path of the inline module that includes it.
pub(crate) fn included_files(file: &str, text: &str) -> Vec<(Vec<String>, String)> {
    (Source::of(text, true).includes.into_iter())
        .filter_map(|(scope, path, _)| Some((scope, resolved(folder(file), &path)?)))
        .collect()
}

/// A way an integration target loads a file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Loaded {
    /// What the harness puts before the names of the file's tests.
    pub(crate) prefix: String,
    /// A `cfg` that can't be told, such as a feature's, decides it.
    pub(crate) uncertain: bool,
}

/// How one integration target loads each file. Visit includes before modules at
/// the same depth, and don't expand a shared or cyclic file twice. What an
/// unknown `cfg` decides comes last: each way it may load a file that nothing
/// loads for certain, as any of them may not be built.
pub(crate) fn test_modules(
    root: String,
    read: &impl Fn(&str) -> Option<String>,
) -> BTreeMap<String, Vec<Loaded>> {
    // Each file with its module path, whether it owns its folder, and the files it is in.
    let mut pending = VecDeque::from([(root, Vec::<String>::new(), true, Vec::<String>::new())]);
    let mut unsure = VecDeque::new();
    let mut found = BTreeMap::<String, Vec<Loaded>>::new();
    let mut visited = 0;
    loop {
        let (next, uncertain) = match pending.pop_front() {
            Some(next) => (Some(next), false),
            None => (unsure.pop_front(), true),
        };
        let Some((file, path, owner, above)) = next else {
            break;
        };
        let prefix = path.join("::");
        let loads = found.entry(file.clone()).or_default();
        if (loads.iter()).any(|load| !load.uncertain || load.prefix == prefix) {
            continue;
        }
        loads.push(Loaded { prefix, uncertain });
        visited += 1;
        let Some(text) = read(&file) else { continue };
        if !text.contains("include") && !text.contains("mod") {
            continue;
        }
        let source = Source::of(&text, true);
        let above = [above.as_slice(), std::slice::from_ref(&file)].concat();
        let mut add = |child: String, scope: &[String], owner, conditional: bool| {
            if child.starts_with("tests/")
                && !child.contains(':')
                && !above.contains(&child)
                && path.len() + scope.len() <= 32
                && visited + pending.len() + unsure.len() < MAX_MODULES
            {
                let queue = if uncertain || conditional {
                    &mut unsure
                } else {
                    &mut pending
                };
                let path = [path.as_slice(), scope].concat();
                queue.push_back((child, path, owner, above.clone()));
            }
        };
        for (scope, include, conditional) in source.includes {
            if let Some(child) = module_file(folder(&file), &include) {
                add(child, &scope, true, conditional);
            }
        }
        for module in source.declared {
            let files = module.files(&file, owner);
            let mut scope = module.scope;
            scope.push(module.name);
            for (child, owner) in files {
                add(child, &scope, owner, module.uncertain);
            }
        }
    }
    found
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

/// The paths of a `use`.
#[derive(Default)]
struct Used {
    /// Each path, without the name it is given or its `*`.
    paths: Vec<Vec<String>>,
    /// Those given another name.
    renamed: Vec<Vec<String>>,
    /// Those of a `*`.
    globs: Vec<Vec<String>>,
}

impl Used {
    /// Whether [`Code::opens`] or [`Code::runs_another`] can't tell a function it brings in by
    /// its name.
    fn hides_reads(&self) -> bool {
        let last = |path: &[String], name: &str| path.last().is_some_and(|last| last == name);
        (self.renamed.iter())
            .any(|path| path.iter().any(|part| part == "fs") || last(path, "Command"))
            || self.globs.iter().any(|path| last(path, "fs"))
    }
}

impl Code {
    /// Don't guess at feature flags or other unknown build settings.
    fn active(&self, at: usize, local_tests: bool) -> Option<bool> {
        match self.word(at) {
            Some("false") => Some(false),
            Some("true") => Some(true),
            _ if !local_tests => None,
            Some("test") => Some(true),
            Some("any") if self.is(at + 1, '(') && self.is(at + 2, ')') => Some(false),
            Some("not") if self.is(at + 1, '(') && self.is(at + 3, ')') => {
                self.active(at + 2, true).map(|active| !active)
            }
            Some("windows") => Some(cfg!(windows)),
            Some("unix") => Some(cfg!(unix)),
            _ => None,
        }
    }

    /// What the attribute at `at` does to its item, with those a `cfg_attr` adds: whether the
    /// item is built (None: that can't be told), and the files its `path`s give, each with
    /// whether it is conditional.
    fn attribute(&self, at: usize, local_tests: bool) -> (Option<bool>, Vec<(String, bool)>) {
        let (mut built, mut files) = (Some(true), Vec::new());
        // Each attribute, and whether it surely applies.
        let mut pending = vec![(at, true)];
        while let Some((at, sure)) = pending.pop() {
            let called = self.is(at + 1, '(');
            match self.word(at) {
                Some("path") if self.is(at + 1, '=') => {
                    files.extend(self.text(at + 2).map(|file| (file.to_owned(), !sure)));
                }
                Some("cfg") if called => match self.active(at + 2, local_tests) {
                    Some(true) => {}
                    Some(false) if sure => built = Some(false),
                    _ => built = built.filter(|built| !built),
                },
                Some("cfg_attr") if called => {
                    let active = self.active(at + 2, local_tests);
                    if active != Some(false) {
                        let sure = sure && active.is_some();
                        let added = self.parts(at + 1).into_iter().skip(1);
                        pending.extend(added.rev().map(|part| (part, sure)));
                    }
                }
                _ => {}
            }
        }
        (built, files)
    }

    /// Where each part between the commas of the bracket at `open` starts.
    fn parts(&self, open: usize) -> Vec<usize> {
        let end = self.closing(open);
        let mut parts = vec![open + 1];
        let mut at = open + 1;
        while at < end {
            if matches!(self.0[at], Token::Mark('(' | '[' | '{')) {
                at = self.closing(at);
            } else if self.is(at, ',') {
                parts.push(at + 1);
            }
            at += 1;
        }
        parts
    }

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

    /// Where the block that `at` is in closes.
    fn block_end(&self, at: usize) -> usize {
        let mut depth = 0usize;
        for (at, token) in self.0.iter().enumerate().skip(at) {
            match token {
                Token::Mark('{') => depth += 1,
                Token::Mark('}') if depth == 0 => return at,
                Token::Mark('}') => depth -= 1,
                _ => {}
            }
        }
        self.0.len()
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

    /// Whether the word at `at` is a function that reads what is at the path it is given.
    /// `imported` says whether the file imports it from an `fs` module.
    fn opens(&self, at: usize, imported: impl Fn() -> bool) -> bool {
        let called = self.is(at + 1, '(');
        let method = at >= 1 && self.is(at - 1, '.');
        let owner = if at >= 3 && self.after_colons(at) {
            self.word(at - 3)
        } else {
            None
        };
        match self.word(at) {
            Some("open") if method => called && !self.is(at + 2, ')'),
            // Of a path, which it isn't given but called on.
            Some("read_dir") if method => called,
            Some("open") => owner == Some("File"),
            Some("read" | "read_to_string" | "read_dir" | "copy" | "canonicalize") => {
                let defined = at >= 1 && self.word(at - 1) == Some("fn");
                let bare = called && !method && !defined && !self.after_colons(at);
                owner == Some("fs") || (bare && imported())
            }
            _ => false,
        }
    }

    /// Whether the `new` at `at` is `Command`'s, for a program that isn't known to be the
    /// crate's own binary ([`Source::text`] follows that one).
    fn runs_another(&self, at: usize) -> bool {
        let command = self.after_colons(at) && at >= 3 && self.word(at - 3) == Some("Command");
        let own = |at: usize| {
            self.text(at)
                .is_some_and(|text| text.starts_with("CARGO_BIN_EXE_"))
        };
        command && !(self.is(at + 1, '(') && (at + 1..self.closing(at + 1)).any(own))
    }

    /// Whether the first argument of the call whose bracket is at `open` says which file it is,
    /// or the folder it is in, so that [`Source::text`] or [`Code::in_package`] reads it.
    fn told_path(&self, open: usize) -> bool {
        if !self.is(open, '(') {
            return false;
        }
        let mut at = open + 1;
        while self.is(at, '&') {
            at += 1;
        }
        let ends = |at: usize| self.is(at, ')') || self.is(at, ',');
        if let Some(text) = self.text(at) {
            return ends(at + 1) && !text.contains(char::is_whitespace);
        }
        let path = self.path(at);
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let bracket = at + (path.len() * 3).saturating_sub(2);
        let told = match path[..] {
            ["format"] => {
                let start = self.text(at + 3).map_or("", |text| known_start(text).0);
                let folder = start.contains('/') && !start.contains(char::is_whitespace);
                folder && ends(self.closing(at + 2) + 1)
            }
            [.., "Path", "new"] | [.., "PathBuf", "from"] => {
                let after = self.closing(bracket) + 1;
                // What is joined to a folder is in it.
                let joined = self.is(after, '.') && self.word(after + 1) == Some("join");
                (ends(after) || joined) && self.told_path(bracket)
            }
            _ => false,
        };
        told || (open..self.closing(open)).any(|at| self.text(at) == Some("CARGO_MANIFEST_DIR"))
    }

    /// Whether the `impl` at `at` starts a block, rather than a type.
    fn starts_item(&self, at: usize) -> bool {
        at == 0
            || matches!(self.0[at - 1], Token::Mark('{' | '}' | ';' | ']'))
            || self.word(at - 1) == Some("unsafe")
    }

    /// Adds the paths of the `use` tree at `at`, after `prefix`, to `used`: gives its end.
    fn used(&self, at: usize, prefix: &[String], used: &mut Used) -> usize {
        let mut path = prefix.to_vec();
        let mut at = at;
        loop {
            if self.is(at, ':') {
                at += 1;
            } else if self.is(at, '{') {
                at += 1;
                while at < self.0.len() && !self.is(at, '}') {
                    at = self.used(at, &path, used).max(at + 1);
                    if self.is(at, ',') {
                        at += 1;
                    }
                }
                return at + 1;
            } else if self.is(at, '*') {
                used.globs.push(path.clone());
                at += 1;
            } else if self.word(at) == Some("as") {
                // `as _` only brings a trait's methods in.
                if self.word(at + 1) != Some("_") {
                    used.renamed.push(path.clone());
                }
                at += 2;
            } else if let Some(word) = self.word(at) {
                path.push(word.to_owned());
                at += 1;
            } else {
                used.paths.push(path);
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
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '"' => return (string, rest),
            // The string goes on at the next line's text.
            '\\' if rest.starts_with(['\n', '\r']) => rest = rest.trim_start(),
            '\\' => {
                if let Some((c, after)) = escaped(rest) {
                    string.push(c);
                    rest = after;
                }
            }
            c => string.push(c),
        }
    }
    (string, "")
}

/// The character of the escape that `text` starts with, after its backslash, and what follows
/// it; none for one that Rust doesn't have.
fn escaped(text: &str) -> Option<(char, &str)> {
    let c = text.chars().next()?;
    let rest = &text[c.len_utf8()..];
    Some(match c {
        'n' => ('\n', rest),
        'r' => ('\r', rest),
        't' => ('\t', rest),
        '0' => ('\0', rest),
        'x' => {
            let code = u8::from_str_radix(rest.get(..2)?, 16).ok()?;
            (char::from(code), &rest[2..])
        }
        'u' => {
            let (code, after) = rest.strip_prefix('{')?.split_once('}')?;
            let code = u32::from_str_radix(&code.replace('_', ""), 16).ok()?;
            (char::from_u32(code)?, after)
        }
        c => (c, rest),
    })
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
    fn a_timed_out_test_goes_to_the_model_when_the_change_edits_what_it_depends_on() {
        for changed in [
            "src/page.rs",
            "src/text.rs",
            "tests/common/mod.rs",
            "tests/data/list.txt",
            "Cargo.lock",
            "build.rs",
            ".config/nextest.toml",
        ] {
            let decision = on_change(&[TIMEOUT, EXIT], &["ui/app.js", changed]);
            assert_eq!(decision, depends("ui::page_loads", changed));
        }
        // What can't be told of a test hides no change that is known.
        let unknown = "mod gone;\nuse app::page::Page;\n#[test]\nfn page_loads() {}\n";
        let decision = decided(
            &[log(&[TIMEOUT, EXIT])],
            Some(&passed()),
            &["src/text.rs"],
            &[("tests/ui.rs", unknown)],
        );
        assert_eq!(decision, depends("ui::page_loads", "src/text.rs"));
    }

    #[test]
    fn a_timed_out_test_that_reads_a_changed_ui_file_itself_goes_to_the_model() {
        let on = |uses: &str| {
            let test = format!("#[test]\nfn links_work() {{ {uses} }}\n");
            let failed = log(&["TIMEOUT [ 300.012s] app::docs links_work", EXIT]);
            let files = [("tests/docs.rs", test.as_str())];
            decided(&[failed], Some(&passed()), &["ui/app.js"], &files)
        };
        for uses in [
            "std::fs::read_to_string(\"ui/app.js\");",
            "std::fs::read_dir(\"ui\");",
            "root().join(\"ui/app.js\");",
            "Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"ui/app.js\");",
        ] {
            assert_eq!(on(uses), depends("docs::links_work", "ui/app.js"), "{uses}");
        }
        for uses in [
            "include_str!(\"../ui/app.js\");",
            "step(\"ui\");",
            "assert_eq!(files, [\"ui/app.js\"]);",
        ] {
            assert_eq!(on(uses), unrelated("docs::links_work", true), "{uses}");
        }
    }

    #[test]
    fn a_timed_out_test_does_not_depend_on_a_file_the_crate_only_mentions() {
        let on = |line: &str, uses: &str| {
            let plan = format!("pub fn plan() {{ {uses} }}");
            let files = [
                ("evidence/claims/x.json", ""),
                (
                    "tests/docs.rs",
                    "use app::plan;\n#[test]\nfn links_work() {}\n",
                ),
                ("src/lib.rs", "pub mod plan;\n"),
                ("src/plan.rs", plan.as_str()),
            ];
            let changed = ["evidence/claims/x.json", "tests/ui.rs"];
            decided(&[log(&[line, EXIT])], Some(&passed()), &changed, &files)
        };
        let timed_out = "TIMEOUT [ 300.012s] app::docs links_work";
        let failed = "FAIL [   0.412s] app::docs links_work";
        let claims = depends("docs::links_work", "evidence/claims/x.json");
        for uses in [
            "format!(\"evidence/claims/{n}.json\\0\");",
            "folder.join(\"evidence/claims\");",
        ] {
            let excused = unrelated("docs::links_work", true);
            assert_eq!(on(timed_out, uses), excused, "{uses}");
            assert_eq!(on(failed, uses), claims, "{uses}");
        }
        let names = "step(\"tests/ui.rs\");";
        assert_eq!(on(timed_out, names), unrelated("docs::links_work", true));
        assert_eq!(
            on(failed, names),
            depends("docs::links_work", "tests/ui.rs")
        );
        for uses in [
            "std::fs::read_dir(\"evidence/claims\");",
            "include_str!(\"../evidence/claims/x.json\");",
            "Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"evidence/claims\");",
        ] {
            assert_eq!(on(timed_out, uses), claims, "{uses}");
        }
    }

    #[test]
    fn a_timed_out_test_goes_to_the_model_when_the_change_edits_another_crate() {
        let changed = "vendor/dep/src/lib.rs";
        // What can't be told of the test doesn't hide it either.
        for text in ["", "mod gone;"] {
            let test = format!("{text}\n#[test]\nfn page_loads() {{}}\n");
            let files = [
                ("tests/ui.rs", test.as_str()),
                ("vendor/dep/Cargo.toml", "[package]\nname = \"dep\"\n"),
                (changed, ""),
            ];
            let on = |line| decided(&[log(&[line, EXIT])], Some(&passed()), &[changed], &files);
            assert_eq!(on(TIMEOUT), depends("ui::page_loads", changed), "{text}");
            let failed = on(FAIL);
            assert!(
                matches!(failed, Decision::Model(Why::DependencyUnknown { .. })),
                "{text}: {failed:?}"
            );
        }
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
        // A path can have escapes.
        for uses in [
            "include_str!(\"../docs/gu\\x69de.md\");",
            "include_str!(\"../docs/gu\\u{69}de.md\");",
            "include_str!(\"../docs/\\u{00_67}uide\\x2Emd\");",
            "include_str!(\"../docs/\\\n    guide.md\");",
            "std::fs::read(\"docs\\\\gu\\x69de.md\");",
        ] {
            let test = format!("#[test]\nfn links_work() {{ {uses} }}\n");
            let failed = log(&["FAIL [   0.412s] app::docs links_work", EXIT]);
            let files = [("tests/docs.rs", test.as_str())];
            assert_eq!(
                decided(&[failed], Some(&passed()), &["docs/guide.md"], &files),
                depends("docs::links_work", "docs/guide.md"),
                "{uses}"
            );
        }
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
            "std::fs::read(\"tests/data/list.txt\");",
            "File::open(&Path::new(\"tests/data/list.txt\"));",
            "fs::read_to_string(std::path::Path::new(\"tests\").join(name));",
            "fs::read_to_string(format!(\"tests/data/{name}.txt\"));",
            "fs::read_dir(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/data\"));",
            "file.read_to_string(&mut text);",
        ] {
            assert_eq!(on(read), unrelated("docs::links_work", false), "{read}");
        }
    }

    #[test]
    fn a_targets_file_and_name_come_from_the_manifest() {
        let on = |manifest: &str, files: &[(&str, &str)], changed: &str| {
            let files = [files, &[("Cargo.toml", manifest)]].concat();
            decided(&[log(&[FAIL, EXIT])], Some(&passed()), &[changed], &files)
        };
        let uses =
            |library: &str| format!("use {library}::page::Page;\n#[test]\nfn page_loads() {{}}\n");
        for (library, manifest) in [
            ("app", "[package]\nname = 'app'\n"),
            ("my_app", "[ package ] # ours\n\"name\"='my-app'\n"),
            ("app", "package.name = \"app\"\n"),
            ("core", "[package]\nname = \"app\"\n[lib]\nname = 'core'\n"),
            (
                "app",
                "[package]\ndescription = \"\"\"\n[lib]\nname = \"no\"\n\"\"\"\nname = \"app\"\n",
            ),
        ] {
            let test = uses(library);
            let decision = on(manifest, &[("tests/ui.rs", &test)], "src/text.rs");
            assert_eq!(
                decision,
                depends("ui::page_loads", "src/text.rs"),
                "{manifest}"
            );
        }

        let manifest = "[package]\nname = \"app\"\nbuild = false\n[lib]\npath = 'lib/app.rs'\n\
                        [[bin]]\nname = \"app\"\npath = \"cmd/app.rs\"\n\
                        [[test]]\nname = \"ui\"\npath = \"suite/page.rs\"\n";
        let test = format!("{}fn run() {{ env!(\"CARGO_BIN_EXE_app\"); }}", uses("app"));
        let files = [
            ("lib/app.rs", "pub mod page;"),
            ("lib/page.rs", "pub struct Page;"),
            ("cmd/app.rs", "mod args;\nfn main() {}"),
            ("cmd/args.rs", ""),
            ("suite/page.rs", test.as_str()),
        ];
        for changed in ["lib/page.rs", "cmd/args.rs"] {
            let decision = on(manifest, &files, changed);
            assert_eq!(decision, depends("ui::page_loads", changed));
        }
        for changed in ["src/page.rs", "tests/ui.rs"] {
            let decision = on(manifest, &files, changed);
            assert_eq!(decision, unrelated("ui::page_loads", false), "{changed}");
        }
        assert_eq!(
            on(manifest, &files, "suite/page.rs"),
            Decision::Model(Why::OwnFileChanged {
                test: "ui::page_loads".to_owned(),
                file: "suite/page.rs".to_owned(),
            })
        );
    }

    #[test]
    fn a_manifest_that_does_not_tell_its_targets_goes_to_the_model_unless_the_test_timed_out() {
        for manifest in [
            "",
            "package = { name = \"app\" }\n",
            "[package]\nname = \"\\u0061pp\"\n",
            "[package]\nname = \"app\"\n[lib]\npath = \"lib/gone.rs\"\n",
            "[package]\nname = \"app\"\n[[bin]]\nname = \"tool\"\n",
            "[package]\nname = \"app\"\nbuild = [\"a.rs\", \"b.rs\"]\n",
        ] {
            let on = |line| {
                let files = [("Cargo.toml", manifest)];
                let logs = [log(&[line, EXIT])];
                decided(&logs, Some(&passed()), &["docs/guide.md"], &files)
            };
            let failed = on(FAIL);
            assert!(
                matches!(failed, Decision::Model(Why::DependencyUnknown { .. })),
                "{manifest}: {failed:?}"
            );
            assert_eq!(on(TIMEOUT), unrelated("ui::page_loads", true), "{manifest}");
        }
    }

    #[test]
    fn a_dependency_that_cannot_be_worked_out_goes_to_the_model_unless_the_test_timed_out() {
        for (why, text) in [
            (
                "a computed path",
                "fn root() -> &'static Path { Path::new(env!(\"CARGO_MANIFEST_DIR\")) }",
            ),
            (
                "a path from the environment",
                "fn a() { std::fs::read_to_string(std::env::var(\"GUIDE\").unwrap()); }",
            ),
            (
                "a path in parts",
                "fn a() { fs::read_to_string(\"doc\".to_owned() + \"s/guide.md\"); }",
            ),
            (
                "a path in a variable",
                "use std::fs::read;\nfn a(path: &Path) { read(path); }",
            ),
            (
                "a path whose folder is filled in",
                "fn a() { File::open(format!(\"doc{end}\")); }",
            ),
            (
                "paths read one by one",
                "fn a() { paths.iter().map(std::fs::read_to_string); }",
            ),
            ("a folder in a variable", "fn a() { path.read_dir(); }"),
            ("a computed embed", "const A: &str = include_str!($file);"),
            ("a module without a file", "mod gone;"),
            ("an include without a file", "include!(\"gone.rs\");"),
            ("a script", "fn run() { node(\"ui/parts/one.js\"); }"),
            (
                "a program's own files",
                "fn a() { Command::new(\"sh\").arg(\"-c\").arg(\"cat docs/guide.md\"); }",
            ),
            (
                "programs run one by one",
                "fn a() { programs.iter().map(std::process::Command::new); }",
            ),
            (
                "a program under another name",
                "use std::process::Command as Run;\nfn a() { Run::new(\"sh\"); }",
            ),
            (
                "`fs` under another name",
                "use std::fs as files;\nfn a() { files::read_to_string(guide()); }",
            ),
            (
                "`fs` itself under another name",
                "use std::{fs::{self as files}, io};\nfn a() { files::read(guide()); }",
            ),
            (
                "a function of `fs` under another name",
                "use std::fs::read_to_string as slurp;\nfn a() { slurp(guide()); }",
            ),
            (
                "`File` under another name",
                "use std::fs::File as F;\nfn a() { F::open(guide()); }",
            ),
            (
                "all of `fs`",
                "use std::fs::*;\nfn a() { read_to_string(guide()); }",
            ),
            (
                "what another module may have of `fs`",
                "use common::*;\nfn a() { read_to_string(guide()); }",
            ),
        ] {
            let test = format!("{text}\n#[test]\nfn page_loads() {{}}\n");
            let files = [("tests/ui.rs", test.as_str())];
            let changed = ["docs/guide.md"];
            let on = |line| decided(&[log(&[line, EXIT])], Some(&passed()), &changed, &files);
            assert!(
                matches!(on(FAIL), Decision::Model(Why::DependencyUnknown { .. })),
                "{why}: {:?}",
                on(FAIL)
            );
            assert_eq!(on(TIMEOUT), unrelated("ui::page_loads", true), "{why}");
        }
    }

    /// The files of a test target `ui` whose `page_loads` is in a file that `tests/ui.rs`
    /// includes, and declares in a `mod` that is never built, for rustfmt.
    const INCLUDED: [(&str, &str); 2] = [
        (
            "tests/ui.rs",
            "mod common;\n#[cfg(false)]\n#[path = \"ui/pages.rs\"]\nmod pages;\n\
             use app::page::Page;\ninclude!(\"ui/pages.rs\");\n#[test]\nfn page_saves() {}\n",
        ),
        (
            "tests/ui/pages.rs",
            "#[test]\nfn page_loads() { common::start(); Page; }\n",
        ),
    ];

    #[test]
    fn module_paths_stay_in_tests_and_cycles_do_not_hide_siblings() {
        let modules = test_modules("tests/ui.rs".into(), &|file| {
            let text = match file {
                "tests/ui.rs" => {
                    r#"
                    #[path = "../outside.rs"] mod outside;
                    #[path = "/absolute.rs"] mod absolute;
                    #[path = "ui"] mod pages {
                        #[cfg(false)] mod disabled { mod absent; }
                        mod forms;
                    }
                "#
                }
                "tests/ui/forms.rs" => {
                    r#"
                    #[path = "../ui.rs"] mod again;
                    #[path = "options.rs"] mod settings;
                "#
                }
                "tests/ui/options.rs" => "",
                "tests/ui/forms/mod.rs" => return None,
                _ => panic!("unexpected read of {file}"),
            };
            Some(text.into())
        });
        for (file, prefix) in [
            ("tests/ui.rs", ""),
            ("tests/ui/forms.rs", "pages::forms"),
            ("tests/ui/options.rs", "pages::forms::settings"),
        ] {
            let prefix = prefix.to_owned();
            let uncertain = false;
            assert_eq!(modules[file], [Loaded { prefix, uncertain }], "{file}");
        }
    }

    #[test]
    fn an_unknown_cfg_keeps_each_way_to_load_a_file_unless_one_is_certain() {
        let loads = |root: &str, file: &str| -> Vec<(String, bool)> {
            let mut modules = test_modules("tests/ui.rs".into(), &|file| {
                (file == "tests/ui.rs").then(|| root.to_owned())
            });
            let loads = modules.remove(file).unwrap_or_default().into_iter();
            loads.map(|load| (load.prefix, load.uncertain)).collect()
        };
        let load = |prefix: &str, uncertain| (prefix.to_owned(), uncertain);
        let old = r#"#[cfg(feature = "old")] #[path = "x.rs"] mod old;"#;
        let new = r#"#[cfg(not(feature = "old"))] #[path = "x.rs"] mod new;"#;
        let (x, in_m) = ("tests/x.rs", "tests/m/x.rs");
        let both = format!("{old} {new}");
        assert_eq!(loads(&both, x), [load("old", true), load("new", true)]);
        for (root, file, expected) in [
            (format!("{old} mod x;").as_str(), x, load("x", false)),
            (r#"#![cfg(feature = "a")] mod x;"#, x, load("x", true)),
            (
                r#"#[cfg(feature = "a")] mod m { fn f() {} mod x; }"#,
                in_m,
                load("m::x", true),
            ),
            (
                r#"mod m { #![cfg(feature = "a")] fn f() {} mod x; }"#,
                in_m,
                load("m::x", true),
            ),
            (
                r#"#[cfg(feature = "a")] mod m {} mod x;"#,
                x,
                load("x", false),
            ),
            (
                r#"#[cfg(feature = "a")] include!("x.rs");"#,
                x,
                load("", true),
            ),
            (
                r#"#[cfg_attr(feature = "a", path = "y.rs")] mod x;"#,
                x,
                load("x", true),
            ),
            (
                r#"#[cfg_attr(feature = "a", cfg(any()))] mod x;"#,
                x,
                load("x", true),
            ),
            (
                "#[cfg_attr(test, cfg(test), allow(a))] mod x;",
                x,
                load("x", false),
            ),
        ] {
            assert_eq!(loads(root, file), [expected], "{root}");
        }
    }

    #[test]
    fn a_conditional_path_of_an_inline_module_keeps_its_folder_and_the_default_one() {
        let alt = r#"#[cfg_attr(feature = "alt", path = "alt")]"#;
        let pages = |folder: &str| (format!("tests/{folder}/pages.rs"), true);
        for (root, expected) in [
            (
                format!("{alt} mod group {{ mod pages; }}"),
                vec![pages("alt"), pages("group")],
            ),
            (
                format!("{alt} #[path = \"own\"] mod group {{ mod pages; }}"),
                vec![pages("alt"), pages("own")],
            ),
            (
                format!("mod a {{ {alt} mod group {{ mod pages; }} }}"),
                vec![pages("a/alt"), pages("a/group")],
            ),
            (
                format!("{alt} mod group {{ {alt} mod b {{ mod pages; }} }}"),
                ["alt/alt", "alt/b", "group/alt", "group/b"]
                    .map(pages)
                    .to_vec(),
            ),
        ] {
            let modules = test_modules("tests/ui.rs".into(), &|file| {
                (file == "tests/ui.rs").then(|| root.clone())
            });
            let found: Vec<_> = (modules.iter())
                .filter(|(file, _)| file.ends_with("/pages.rs"))
                .map(|(file, loads)| (file.clone(), loads.iter().all(|load| load.uncertain)))
                .collect();
            assert_eq!(found, expected, "{root}");
        }
    }

    #[test]
    fn local_tests_skip_what_a_macros_body_declares_but_ci_dependencies_keep_it() {
        let text = "#[cfg(false)]\n#[path = \"none.rs\"]\nmacro_rules! unused {\n    \
                    () => { mod a; include!(\"b.rs\"); };\n}\nmod pages;\n";
        let declared = |local_tests| -> Vec<(String, Vec<String>)> {
            (Source::of(text, local_tests).declared.into_iter())
                .map(|module| (module.name, module.paths))
                .collect()
        };
        let plain = |name: &str| (name.to_owned(), Vec::new());
        assert_eq!(declared(true), [plain("pages")]);
        assert_eq!(declared(false), [plain("a"), plain("pages")]);
        assert!(included_files("tests/ui.rs", text).is_empty());
        assert_eq!(Source::of(text, false).includes.len(), 1);
    }

    #[test]
    fn an_inactive_mod_does_not_give_an_included_test_a_second_name() {
        let logs = [log(&[
            "TIMEOUT [ 300.012s] (7/9) app::ui pages::page_loads",
            EXIT,
        ])];
        let main = main_ran(&[("ui::pages::page_loads", "ok")]);
        let decision = decided(&logs, Some(&main), &["tests/ui/pages.rs"], &INCLUDED);
        assert_eq!(
            decision,
            Decision::Model(Why::OwnFileUnknown {
                test: "ui::pages::page_loads".into(),
            })
        );
        let active = [
            ("tests/ui.rs", "#[path = \"ui/pages.rs\"] mod pages;"),
            INCLUDED[1],
        ];
        assert_eq!(
            decided(&logs, Some(&main), &["tests/ui/pages.rs"], &active),
            Decision::Model(Why::OwnFileChanged {
                test: "ui::pages::page_loads".into(),
                file: "tests/ui/pages.rs".into(),
            })
        );
        let logs = [log(&[TIMEOUT, EXIT])];
        assert_eq!(
            decided(&logs, Some(&passed()), &["tests/ui/pages.rs"], &INCLUDED),
            Decision::Model(Why::OwnFileChanged {
                test: "ui::page_loads".into(),
                file: "tests/ui/pages.rs".into(),
            })
        );
    }

    #[test]
    fn a_test_in_an_included_file_is_found_by_the_name_it_has_where_it_is_included() {
        let on = |line, changed| {
            let logs = [log(&[line, EXIT])];
            decided(&logs, Some(&passed()), &[changed], &INCLUDED)
        };
        for (line, timed_out) in [(TIMEOUT, true), (FAIL, false)] {
            let other = on(line, "docs/guide.md");
            assert_eq!(other, unrelated("ui::page_loads", timed_out));
            let own = Decision::Model(Why::OwnFileChanged {
                test: "ui::page_loads".to_owned(),
                file: "tests/ui/pages.rs".to_owned(),
            });
            assert_eq!(on(line, "tests/ui/pages.rs"), own);
            // The file that includes it, and what only that one names.
            for changed in ["tests/ui.rs", "tests/common/mod.rs", "src/page.rs"] {
                assert_eq!(on(line, changed), depends("ui::page_loads", changed));
            }
        }
        // In an inline module, the test's name has that module's.
        let inline = [
            ("tests/ui.rs", "mod web { include!(\"ui/pages.rs\"); }"),
            INCLUDED[1],
        ];
        let line = "TIMEOUT [ 300.012s] (7/9) app::ui web::page_loads";
        let main = main_ran(&[("ui::web::page_loads", "ok")]);
        let logs = [log(&[line, EXIT])];
        let decision = decided(&logs, Some(&main), &["docs/guide.md"], &inline);
        assert_eq!(decision, unrelated("ui::web::page_loads", true));
    }

    #[test]
    fn a_file_read_by_what_an_including_or_included_file_imports_goes_to_the_model() {
        let import = "use std::fs::read_to_string;";
        let read = "fn a() { read_to_string(guide()); }";
        for (ui, pages) in [(import, read), (read, import)] {
            let ui = format!("{ui}\ninclude!(\"ui/pages.rs\");\n");
            let pages = format!("{pages}\n#[test]\nfn page_loads() {{}}\n");
            let files = [
                ("tests/ui.rs", ui.as_str()),
                ("tests/ui/pages.rs", pages.as_str()),
            ];
            let logs = [log(&[FAIL, EXIT])];
            let decision = decided(&logs, Some(&passed()), &["docs/guide.md"], &files);
            assert!(
                matches!(decision, Decision::Model(Why::DependencyUnknown { .. })),
                "{decision:?}"
            );
        }
    }

    #[test]
    fn the_crates_own_binary_and_a_function_of_the_same_name_can_be_followed() {
        for text in [
            "fn a() { Command::new(env!(\"CARGO_BIN_EXE_app\")).arg(\"run\"); }",
            "use common::*;\nfn a() { read(1); }\nfn read(n: u8) {}",
            "use std::fmt::Write as _;\nuse std::io::Result as Done;",
        ] {
            let test = format!("{text}\n#[test]\nfn page_loads() {{}}\n");
            let files = [("tests/ui.rs", test.as_str())];
            let logs = [log(&[FAIL, EXIT])];
            let decision = decided(&logs, Some(&passed()), &["docs/guide.md"], &files);
            assert_eq!(decision, unrelated("ui::page_loads", false), "{text}");
        }
    }

    #[test]
    fn modules_in_themselves_or_too_many_end_and_go_to_the_model_unless_the_test_timed_out() {
        let twice = |file: &str| {
            let module = |name| format!("#[cfg(any())]\n#[path = \"{file}\"]\nmod {name};\n");
            module("a") + &module("b")
        };
        let itself = vec![("src/lib.rs".to_owned(), twice("lib.rs"))];
        let around = vec![
            ("src/lib.rs".to_owned(), twice("one.rs")),
            ("src/one.rs".to_owned(), twice("lib.rs")),
        ];
        // No file is in itself, but each level doubles the modules.
        let mut doubled = vec![("src/lib.rs".to_owned(), twice("m0.rs"))];
        doubled.extend((0..30).map(|n| (format!("src/m{n}.rs"), twice(&format!("m{}.rs", n + 1)))));
        doubled.push(("src/m30.rs".to_owned(), String::new()));
        for files in [itself, around, doubled] {
            let files: Vec<(&str, &str)> = (files.iter())
                .map(|(file, text)| (file.as_str(), text.as_str()))
                .collect();
            let on = |line| {
                let logs = [log(&[line, EXIT])];
                decided(&logs, Some(&passed()), &["docs/guide.md"], &files)
            };
            let failed = on(FAIL);
            assert!(
                matches!(failed, Decision::Model(Why::DependencyUnknown { .. })),
                "{failed:?}"
            );
            assert_eq!(on(TIMEOUT), unrelated("ui::page_loads", true));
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
        let absent = main_ran(&[("ui::page_saves", "ok")]);
        assert_eq!(not_passed(&absent), NOT_REPORTED);
        assert_eq!(not_passed(&[]), NOT_REPORTED);
        // It passed there on Windows only, and this job ran on Linux.
        let mut windows = passed();
        windows[0].windows = true;
        assert_eq!(not_passed(&windows), NOT_REPORTED);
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
