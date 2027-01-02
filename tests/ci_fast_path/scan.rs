//! Which tests read this repository's own files under `.proofkin/skills/`, from their source.
//!
//! The scan follows values that can hold such a path: the repository's root (Rust's
//! `CARGO_MANIFEST_DIR` and working folder, a script's `__dirname`), and strings that name the
//! folder or a part of it. It follows them through variables, constants, loops, closures and the
//! functions a test calls, with the values they are called with, into the library too. A test
//! reads the folder when such a value becomes a path in it under the root. A path under a folder
//! the scan knows nothing of, such as a temporary one, is no value at all.

#[path = "lex.rs"]
mod lex;

use lex::{Kind, Lexed};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Starts a path under the repository's root.
const ROOT: char = '\u{0}';
/// Text the scan doesn't know, in a string.
const UNKNOWN: char = '\u{1}';
/// Any entry of a folder that was listed.
const ENTRY: &str = "\u{2}";

const FOLDER: [&str; 2] = [".proofkin", "skills"];
/// The Git commands that list or read files without naming each.
const GIT: [&str; 5] = ["git", "ls-files", "ls-tree", "grep", "archive"];
const READS: [&str; 16] = [
    "read",
    "read_to_string",
    "read_dir",
    "open",
    "copy",
    "metadata",
    "canonicalize",
    "readFile",
    "readFileSync",
    "readdir",
    "readdirSync",
    "existsSync",
    "statSync",
    "createReadStream",
    "copyFileSync",
    "cpSync",
];

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Value {
    Text(String),
    /// A tuple's items, or a script's array's.
    Items(Vec<Values>),
    Fields(BTreeMap<String, Values>),
    Function(Function),
}

type Values = BTreeSet<Value>;
type Span = (usize, usize);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
struct Function {
    file: usize,
    params: Span,
    body: Span,
    /// Declared at the top of its file, so it uses none of its caller's variables.
    top: bool,
}

struct Source {
    path: String,
    script: bool,
    lexed: Lexed,
    /// By name, each with the type whose impl it is in.
    functions: HashMap<String, Vec<(String, Function)>>,
    constants: HashMap<String, Vec<Span>>,
    tests: Vec<(String, Function)>,
    /// The names `use` or `require` brings, each with the module it is from and its name there.
    imports: HashMap<String, (String, String)>,
    /// The modules whose every name it uses.
    globs: Vec<String>,
}

pub fn walk(folder: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// The repository's tests and what they may call: each file's path from `root`, and its text.
pub fn repository(root: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for folder in ["src", "tests"] {
        walk(&root.join(folder), &mut files);
    }
    let mut sources: Vec<(String, String)> = files
        .iter()
        .filter(|file| {
            let extension = file.extension().and_then(|e| e.to_str());
            matches!(extension, Some("rs" | "cjs" | "mjs"))
        })
        .map(|file| {
            let path = file.strip_prefix(root).unwrap().to_str().unwrap();
            let text = std::fs::read_to_string(file).unwrap();
            (path.replace('\\', "/"), text)
        })
        .collect();
    sources.sort();
    sources
}

/// The tests of a Rust file, by name.
pub fn rust_tests(text: &str) -> BTreeSet<String> {
    let source = Source::new(0, "tests/x.rs", text.to_owned());
    source.tests.into_iter().map(|(name, _)| name).collect()
}

/// The tests that read `.proofkin/skills/` of the repository, each with where: a Rust test as
/// its file and name, a script as its file.
pub fn readers(sources: &[(String, String)]) -> BTreeMap<String, String> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let numbered: Vec<_> = sources.iter().enumerate().collect();
    let share = numbered.len().div_ceil(threads).max(1);
    let files: Vec<Source> = std::thread::scope(|scope| {
        let parts: Vec<_> = numbered
            .chunks(share)
            .map(|part| {
                scope.spawn(move || {
                    let new = |(at, (path, text)): &(usize, &(String, String))| {
                        Source::new(*at, path, text.clone())
                    };
                    part.iter().map(new).collect::<Vec<_>>()
                })
            })
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().unwrap())
            .collect()
    });
    let repository = Repository::new(&files);
    let units: Vec<Unit> = files.iter().enumerate().flat_map(units_of).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let work = || {
            let mut scan = Scan::new(&repository);
            let units = std::iter::from_fn(|| units.get(next.fetch_add(1, Ordering::Relaxed)));
            units.filter_map(|unit| scan.unit(unit)).collect::<Vec<_>>()
        };
        // A test's calls go deep, and each takes several frames of this scan's.
        let deep = || std::thread::Builder::new().stack_size(1 << 28);
        let workers: Vec<_> = (0..threads)
            .map(|_| deep().spawn_scoped(scope, work).unwrap())
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    })
}

/// What a test's name is and where it starts: a script's, at its top.
type Unit<'a> = (usize, Option<&'a (String, Function)>);

fn units_of((at, file): (usize, &Source)) -> Vec<Unit<'_>> {
    if !file.script {
        return file.tests.iter().map(|test| (at, Some(test))).collect();
    }
    let is_test = file.path.starts_with("tests/") && file.path.matches('/').count() == 1;
    is_test.then_some((at, None)).into_iter().collect()
}

impl Source {
    fn new(file: usize, path: &str, text: String) -> Source {
        let script = !path.ends_with(".rs");
        let mut source = Source {
            path: path.to_owned(),
            script,
            lexed: lex::lex(text, script),
            functions: HashMap::new(),
            constants: HashMap::new(),
            tests: Vec::new(),
            imports: HashMap::new(),
            globs: Vec::new(),
        };
        source.index(file);
        source
    }

    fn is(&self, at: usize, word: &str) -> bool {
        at < self.lexed.tokens.len()
            && self.lexed.word(at) == word
            && matches!(self.lexed.tokens[at].kind, Kind::Word | Kind::Punct)
    }

    fn is_word(&self, at: usize) -> bool {
        self.lexed
            .tokens
            .get(at)
            .is_some_and(|token| token.kind == Kind::Word)
    }

    /// The index after the bracket that closes the one at `at`.
    fn after(&self, at: usize) -> usize {
        match self.lexed.tokens[at].pair {
            u32::MAX => self.lexed.tokens.len(),
            pair => (pair as usize + 1).max(at + 1),
        }
    }

    fn opens(&self, at: usize) -> bool {
        self.lexed.tokens[at].pair != u32::MAX && self.lexed.tokens[at].pair as usize > at
    }

    /// The first of `words` from `at` to `end`, outside any bracket opened on the way.
    fn find(&self, at: usize, end: usize, words: &[&str]) -> Option<usize> {
        let mut at = at;
        while at < end {
            if words.iter().any(|word| self.is(at, word)) {
                return Some(at);
            }
            at = if self.opens(at) {
                self.after(at)
            } else {
                at + 1
            };
        }
        None
    }

    /// The parts of a span between its commas; `types` when `<` and `>` are brackets in it.
    fn parts(&self, (start, end): Span, types: bool) -> Vec<Span> {
        let mut parts = Vec::new();
        let (mut from, mut at, mut angles) = (start, start, 0);
        while at < end {
            if types && self.is(at, "<") {
                angles += 1;
            } else if types && self.is(at, ">") {
                angles -= 1;
            } else if angles <= 0 && self.is(at, ",") {
                parts.push((from, at));
                from = at + 1;
            }
            at = if self.opens(at) {
                self.after(at)
            } else {
                at + 1
            };
        }
        if from < end {
            parts.push((from, end));
        }
        parts
    }

    /// Whether a Rust function takes `self`, so that `value.name()` can be a call of it.
    fn takes_self(&self, function: &Function) -> bool {
        let first = self.parts(function.params, true).into_iter().next();
        first.is_some_and(|(start, end)| (start..end).any(|at| self.is(at, "self")))
    }

    /// After the `<...>` that starts at `at`.
    fn after_types(&self, at: usize) -> usize {
        let (mut at, mut depth) = (at, 0);
        while at < self.lexed.tokens.len() {
            if self.is(at, "<") {
                depth += 1;
            } else if self.is(at, ">") {
                depth -= 1;
            }
            at = if self.opens(at) {
                self.after(at)
            } else {
                at + 1
            };
            if depth == 0 {
                break;
            }
        }
        at
    }

    fn index(&mut self, file: usize) {
        let end = self.lexed.tokens.len();
        // The impl blocks around the current word: where each ends, and its type.
        let mut impls: Vec<(usize, String)> = Vec::new();
        let (mut at, mut is_test, mut depth) = (0, false, 0_usize);
        while at < end {
            impls.retain(|(until, _)| at < *until);
            if self.lexed.tokens[at].kind == Kind::Punct {
                match self.lexed.word(at).as_bytes()[0] {
                    b'#' if !self.script && self.is(at + 1, "[") => {
                        let mut last = at + 2;
                        while self.is(last + 1, "::") {
                            last += 2;
                        }
                        is_test |= self.is(last, "test");
                        at = self.after(at + 1);
                        continue;
                    }
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b';' => is_test = false,
                    _ => {}
                }
                at += 1;
                continue;
            }
            if self.lexed.tokens[at].kind != Kind::Word {
                at += 1;
                continue;
            }
            match self.lexed.word(at) {
                "impl" if !self.script => {
                    if let Some(open) = self.find(at, end, &["{", ";"]) {
                        let from = (at..open).rev().find(|&at| self.is(at, "for"));
                        let mut name = from.unwrap_or(at) + 1;
                        if self.is(name, "<") {
                            name = self.after_types(name);
                        }
                        while self.is(name + 1, "::") {
                            name += 2;
                        }
                        // `impl` in a signature isn't a block.
                        if self.is_word(name) && at > 0 && !self.is(at - 1, ":") {
                            let name = self.lexed.word(name).to_owned();
                            impls.push((self.after(open), name));
                        }
                    }
                }
                "fn" | "function" if self.is_word(at + 1) => {
                    let name = self.lexed.word(at + 1).to_owned();
                    let open = self.find(at + 2, end, &["("]);
                    if let Some(function) = open.and_then(|open| self.function(file, open, depth)) {
                        if is_test {
                            self.tests.push((name.clone(), function));
                        }
                        let of = impls.last().map_or(String::new(), |(_, name)| name.clone());
                        self.functions.entry(name).or_default().push((of, function));
                    }
                    is_test = false;
                }
                "const" | "static" if !self.script && self.is(at + 2, ":") => {
                    let name = self.lexed.word(at + 1).to_owned();
                    let stop = self.find(at, end, &[";"]).unwrap_or(end);
                    if let Some(equals) = self.find(at, stop, &["="]) {
                        self.constants
                            .entry(name)
                            .or_default()
                            .push((equals + 1, stop));
                    }
                }
                // Not the `use<>` of a returned `impl`.
                "use" if !self.script && !self.is(at + 1, "<") => {
                    let stop = self.find(at, end, &[";"]).unwrap_or(end);
                    self.uses((at + 1, stop), "");
                    at = stop;
                }
                "const" | "import" if self.script => self.requires(at),
                _ => {}
            }
            at += 1;
        }
    }

    /// The function whose parameters open at `open`, if it has a body.
    fn function(&self, file: usize, open: usize, depth: usize) -> Option<Function> {
        let params = (open + 1, self.after(open) - 1);
        let end = self.lexed.tokens.len();
        let body = self.find(self.after(open), end, &["{", ";"])?;
        self.is(body, "{").then(|| Function {
            file,
            params,
            body: (body + 1, self.after(body) - 1),
            top: !self.script || depth == 0,
        })
    }

    /// The names a `use` brings, each with the module before it.
    fn uses(&mut self, (start, end): Span, module: &str) {
        for (from, to) in self.parts((start, end), false) {
            let (mut at, mut module, mut name) = (from, module.to_owned(), String::new());
            while at < to {
                if self.is(at, "{") {
                    let inner = (at + 1, self.after(at) - 1);
                    self.uses(inner, &module);
                    name.clear();
                    break;
                }
                if self.is(at, "*") {
                    self.globs.push(module.clone());
                    name.clear();
                    break;
                }
                if self.is(at, "as") {
                    break;
                }
                if self.is(at, "::") {
                    module = std::mem::take(&mut name);
                } else {
                    name = self.lexed.word(at).to_owned();
                }
                at += 1;
            }
            if name == "self" {
                name = module.clone();
            }
            if !name.is_empty() {
                let known = self.lexed.word(to - 1).to_owned();
                let known = if known == "self" { name.clone() } else { known };
                self.imports.insert(known, (module, name));
            }
        }
    }

    /// The names `const {...} = require("./...")` or `import {...} from "./..."` brings.
    fn requires(&mut self, at: usize) {
        let end = self.lexed.tokens.len();
        let import = self.is(at, "import");
        let names = (at + 1, self.after_names(at + 1));
        let from = if import {
            names.1 + 1
        } else if self.is(names.1, "=") && self.is(names.1 + 1, "require") {
            names.1 + 3
        } else {
            return;
        };
        if from >= end || self.lexed.tokens[from].kind != Kind::Text {
            return;
        }
        let module = self.lexed.string(from);
        if !module.starts_with('.') {
            return;
        }
        let folder = self.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let module = normal(&format!("{ROOT}/{folder}/{module}")).unwrap_or_default();
        let module = module.trim_start_matches([ROOT, '/']).to_owned();
        let inner = if self.is(names.0, "{") {
            (names.0 + 1, names.1 - 1)
        } else {
            names
        };
        for (from, to) in self.parts(inner, false) {
            let name = self.lexed.word(from).to_owned();
            let known = self.lexed.word(to - 1).to_owned();
            self.imports.insert(known, (module.clone(), name));
        }
    }

    fn after_names(&self, at: usize) -> usize {
        if at < self.lexed.tokens.len() && self.opens(at) {
            self.after(at)
        } else {
            at + 1
        }
    }
}

/// A path's text without `.` and `..`: from the root, or as it is. None for one that leaves the
/// root, or that starts with text the scan doesn't know.
fn normal(text: &str) -> Option<String> {
    // `file://` or an option may stand before the root.
    let text = text.rfind(ROOT).map_or(text, |at| &text[at..]);
    if text.len() > 300 || text.starts_with(UNKNOWN) {
        return None;
    }
    let rooted = text.starts_with(ROOT);
    let mut parts: Vec<&str> = Vec::new();
    for part in text.trim_start_matches(ROOT).split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if rooted => return None,
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    Some(match (rooted, path.is_empty()) {
        (true, true) => ROOT.to_string(),
        (true, false) => format!("{ROOT}/{path}"),
        (false, true) => ".".to_owned(),
        (false, false) => path,
    })
}

/// How far a normal path goes along the skills' folder: 2 when it is in it.
fn along(path: &str) -> Option<usize> {
    let path = path.trim_start_matches(ROOT).trim_start_matches('/');
    let parts = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".");
    let mut along = 0;
    for (part, folder) in parts.zip(FOLDER) {
        if part != folder && part != ENTRY {
            return None;
        }
        along += 1;
    }
    Some(along)
}

/// `text` as a value, if it can become part of a path into the folder.
fn value(text: &str, script: bool) -> Values {
    let mut values = Values::new();
    if !text.contains(ROOT) && (text.is_empty() || text.contains([' ', '\n'])) {
        return values;
    }
    if let Some(path) = normal(text) {
        let keep = if path.starts_with(ROOT) {
            // A script's paths go up from its own folder again.
            along(&path).is_some() || (script && path.matches('/').count() <= 2)
        } else {
            let first = path.split('/').next().unwrap_or_default();
            let part = |part: &str| FOLDER.contains(&part) || part == "." || part == "..";
            // A leading `/` is lost here, and only matters to text joined to the root's.
            part(first) || path.contains(".proofkin/") || GIT.contains(&path.as_str())
        };
        if keep {
            let slash = !path.starts_with(ROOT) && text.starts_with(['/', '\\']);
            let path = if slash { format!("/{path}") } else { path };
            values.insert(Value::Text(path));
        }
    }
    values
}

fn texts(values: &Values, into: &mut BTreeSet<String>) {
    for value in values {
        match value {
            Value::Text(text) => {
                into.insert(text.clone());
            }
            Value::Items(items) => items.iter().for_each(|item| texts(item, into)),
            Value::Fields(fields) => fields.values().for_each(|field| texts(field, into)),
            Value::Function(_) => {}
        }
    }
}

fn all_texts(values: &Values) -> BTreeSet<String> {
    let mut into = BTreeSet::new();
    texts(values, &mut into);
    into
}

fn has_function(values: &Values) -> bool {
    values.iter().any(|value| match value {
        Value::Text(_) => false,
        Value::Items(items) => items.iter().any(has_function),
        Value::Fields(fields) => fields.values().any(has_function),
        Value::Function(_) => true,
    })
}

fn functions_in(values: &Values, into: &mut Vec<Function>) {
    for value in values {
        match value {
            Value::Function(function) => into.push(*function),
            Value::Items(items) => items.iter().for_each(|item| functions_in(item, into)),
            Value::Fields(fields) => fields.values().for_each(|field| functions_in(field, into)),
            Value::Text(_) => {}
        }
    }
}

fn without_functions(values: &Values) -> Values {
    let value = |value: &&Value| !matches!(value, Value::Function(_));
    values.iter().filter(value).cloned().collect()
}

fn field(values: &Values, name: &str) -> Values {
    let mut found = Values::new();
    for value in values {
        match value {
            Value::Fields(fields) => found.extend(fields.get(name).into_iter().flatten().cloned()),
            Value::Items(items) => match name.parse::<usize>() {
                Ok(at) => found.extend(items.get(at).into_iter().flatten().cloned()),
                Err(_) => {
                    found.insert(value.clone());
                }
            },
            _ => {
                found.insert(value.clone());
            }
        }
    }
    found
}

/// What a loop over `values` goes through: a script's array by its items.
fn each(values: &Values, script: bool) -> Values {
    let mut found = Values::new();
    for value in values {
        match value {
            Value::Items(items) if script => found.extend(items.iter().flatten().cloned()),
            _ => {
                found.insert(value.clone());
            }
        }
    }
    found
}

struct Repository<'a> {
    files: &'a [Source],
    /// The files of a module by its name, and those with an impl of a type.
    modules: HashMap<String, Vec<usize>>,
    types: HashMap<&'a str, BTreeSet<usize>>,
    /// The files with a method of a name.
    methods: HashMap<&'a str, BTreeSet<usize>>,
    paths: HashMap<&'a str, usize>,
}

impl<'a> Repository<'a> {
    fn new(files: &'a [Source]) -> Repository<'a> {
        let mut repository = Repository {
            files,
            modules: HashMap::new(),
            types: HashMap::new(),
            methods: HashMap::new(),
            paths: HashMap::new(),
        };
        for (at, file) in files.iter().enumerate() {
            repository.paths.insert(&file.path, at);
            if file.script {
                continue;
            }
            let module = file.path.trim_end_matches(".rs").trim_end_matches("/mod");
            let module = module.rsplit('/').next().unwrap().to_owned();
            repository.modules.entry(module).or_default().push(at);
            for (name, functions) in &file.functions {
                for (of, function) in functions.iter().filter(|(of, _)| !of.is_empty()) {
                    repository.types.entry(of).or_default().insert(at);
                    if file.takes_self(function) {
                        repository.methods.entry(name).or_default().insert(at);
                    }
                }
            }
        }
        repository
    }

    /// The files that the module `super` of a file can be: itself for a module inside it, and
    /// the file above it.
    fn above(&self, file: usize) -> Vec<usize> {
        let path = self.files[file].path.trim_end_matches(".rs");
        let above = path.rsplit_once('/').map(|(folder, _)| folder);
        let above = above.and_then(|folder| {
            let files = [format!("{folder}.rs"), format!("{folder}/mod.rs")];
            files.iter().find_map(|path| self.paths.get(path.as_str()))
        });
        std::iter::once(file).chain(above.copied()).collect()
    }

    fn module(&self, file: usize, module: &str) -> Vec<usize> {
        match module {
            "" | "self" | "Self" => vec![file],
            "super" => self.above(file),
            _ => self.modules.get(module).cloned().unwrap_or_default(),
        }
    }

    /// The functions `name` can be, called in `file` as `module::name`, or as `name` alone.
    fn functions(&self, file: usize, module: Option<&str>, name: &str) -> Vec<Function> {
        let of_type = |file: usize, of: &str| -> Vec<Function> {
            let functions = self.files[file].functions.get(name).into_iter().flatten();
            let functions = functions.filter(|(is, _)| is == of);
            functions.map(|(_, function)| *function).collect()
        };
        let source = &self.files[file];
        let Some(module) = module else {
            let own = of_type(file, "");
            if !own.is_empty() {
                return own;
            }
            if let Some((module, name)) = source.imports.get(name) {
                if source.script {
                    let file = self.paths.get(module.as_str());
                    let functions = file.and_then(|&at| self.files[at].functions.get(name));
                    let functions = functions.into_iter().flatten();
                    return functions.map(|(_, function)| *function).collect();
                }
                return self.functions(file, Some(module), name);
            }
            let globs = source.globs.iter();
            return globs
                .flat_map(|glob| self.module(file, glob))
                .filter(|&at| at != file)
                .flat_map(|at| of_type(at, ""))
                .collect();
        };
        if module == "Self" {
            let functions = source.functions.get(name).into_iter().flatten();
            return functions.map(|(_, function)| *function).collect();
        }
        let types = self.types.get(module).into_iter().flatten();
        let mut found: Vec<Function> = types.flat_map(|&at| of_type(at, module)).collect();
        // A module may be known here by another name, or be one inside this file.
        let module = source.imports.get(module).map_or(module, |(_, name)| name);
        let files = self.module(file, module).into_iter();
        found.extend(files.flat_map(|at| of_type(at, "")));
        found
    }

    fn constants(&self, file: usize, module: Option<&str>, name: &str) -> Vec<(usize, Span)> {
        let of = |file: usize, name: &str| -> Vec<(usize, Span)> {
            let constants = self.files[file].constants.get(name).into_iter().flatten();
            constants.map(|span| (file, *span)).collect()
        };
        let source = &self.files[file];
        let files = match module {
            Some(module) => self.module(file, module),
            None => {
                let own = of(file, name);
                if !own.is_empty() {
                    return own;
                }
                if let Some((module, name)) = source.imports.get(name) {
                    let files = self.module(file, module).into_iter();
                    return files.flat_map(|at| of(at, name)).collect();
                }
                let globs = source.globs.iter();
                globs.flat_map(|glob| self.module(file, glob)).collect()
            }
        };
        files.into_iter().flat_map(|at| of(at, name)).collect()
    }
}

type Answer = (Values, Vec<String>);
/// A script's own variables and what running it reads.
type Module = (Vec<(String, Values)>, Vec<String>);

struct Scan<'a> {
    repository: &'a Repository<'a>,
    /// The variables in scope, the innermost last.
    variables: Vec<(String, Values)>,
    /// How many of them are a script's own, at the top of its file.
    top: usize,
    hits: Vec<String>,
    /// The script whose variables those are.
    running: usize,
    /// How often a script's own variable got more values since it was declared.
    growths: usize,
    answers: HashMap<(Function, usize, Vec<Values>), Answer>,
    /// The answers of closures, by what they were given and the variables they can use.
    closures: HashMap<(Function, u64), Answer>,
    /// The names in each function's body.
    words: HashMap<Function, Rc<BTreeSet<&'a str>>>,
    /// The outermost variable a call gave more values to.
    grown: usize,
    constants: HashMap<(usize, Span), Answer>,
    modules: HashMap<usize, Module>,
    /// The calls under way.
    calls: HashSet<Function>,
}

impl<'a> Scan<'a> {
    fn new(repository: &'a Repository<'a>) -> Scan<'a> {
        Scan {
            repository,
            variables: Vec::new(),
            top: 0,
            hits: Vec::new(),
            running: usize::MAX,
            growths: 0,
            answers: HashMap::new(),
            closures: HashMap::new(),
            words: HashMap::new(),
            grown: usize::MAX,
            constants: HashMap::new(),
            modules: HashMap::new(),
            calls: HashSet::new(),
        }
    }

    fn source(&self, file: usize) -> &'a Source {
        &self.repository.files[file]
    }

    fn hit(&mut self, file: usize, at: usize, what: &str) {
        let source = self.source(file);
        let why = format!("{what} at {}:{}", source.path, source.lexed.line(at));
        if !self.hits.contains(&why) {
            self.hits.push(why);
        }
    }

    /// `values`, noting any that is a path in the skills' folder under the root.
    fn check(&mut self, file: usize, at: usize, values: Values) -> Values {
        for value in &values {
            if let Value::Text(text) = value
                && text.starts_with(ROOT)
                && along(text) == Some(2)
            {
                let path = text.trim_start_matches([ROOT, '/']).replace(ENTRY, "*");
                self.hit(file, at, &path);
            }
        }
        values
    }

    /// The name of a test that reads the folder, and where it does.
    fn unit(&mut self, &(file, test): &Unit) -> Option<(String, String)> {
        let path = &self.source(file).path;
        let Some((name, test)) = test else {
            return Some((path.clone(), self.module(file)?));
        };
        self.hits.clear();
        self.call(*test, &[]);
        Some((format!("{path}::{name}"), self.hits.first()?.clone()))
    }

    /// Runs a script's top level, once, and says whether it reads the folder.
    fn module(&mut self, file: usize) -> Option<String> {
        if let Some((_, hits)) = self.modules.get(&file) {
            return hits.first().cloned();
        }
        self.modules.insert(file, Default::default());
        let variables = std::mem::take(&mut self.variables);
        let hits = std::mem::take(&mut self.hits);
        let calls = std::mem::take(&mut self.calls);
        let top = std::mem::replace(&mut self.top, usize::MAX);
        let running = std::mem::replace(&mut self.running, file);
        self.statements(file, (0, self.source(file).lexed.tokens.len()));
        self.running = running;
        self.top = top;
        self.calls = calls;
        let variables = std::mem::replace(&mut self.variables, variables);
        let hits = std::mem::replace(&mut self.hits, hits);
        let first = hits.first().cloned();
        self.modules.insert(file, (variables, hits));
        first
    }

    /// Calls a function with each parameter's values.
    fn call(&mut self, function: Function, args: &[Values]) -> Values {
        if self.calls.contains(&function) && !args.iter().any(|arg| self.is_entry(arg)) {
            return Values::new();
        }
        if self.calls.len() > 60 {
            return Values::new();
        }
        if self.source(function.file).script && function.file != self.running {
            return self.call_other_script(function, args);
        }
        // A closure uses the variables around it, so its values stay in sight.
        if !function.top || args.iter().any(has_function) {
            return self.call_closure(function, args);
        }
        let key = (function, self.growths, args.to_vec());
        if let Some((values, hits)) = self.answers.get(&key).cloned() {
            self.add_hits(&hits);
            return values;
        }
        self.answers.insert(key.clone(), Answer::default());
        let top = self.top.min(self.variables.len());
        let script = self.source(function.file).script;
        let hidden = self.variables.split_off(if script { top } else { 0 });
        let hits = std::mem::take(&mut self.hits);
        let grown = std::mem::replace(&mut self.grown, usize::MAX);
        let values = self.enter(function, args);
        let own = std::mem::replace(&mut self.hits, hits);
        // Only a script's own variables are among both the function's and its caller's.
        self.grown = if script && self.grown < top {
            self.grown.min(grown)
        } else {
            grown
        };
        self.variables.extend(hidden);
        self.add_hits(&own);
        self.answers.insert(key, (values.clone(), own));
        values
    }

    /// Calls a function of another script, which uses that script's own variables.
    fn call_other_script(&mut self, function: Function, args: &[Values]) -> Values {
        self.load(function.file);
        let own = self.modules[&function.file].0.clone();
        // A callback it is given still uses its caller's.
        let callback = args.iter().any(has_function);
        let around = if callback {
            self.variables.clone()
        } else {
            Vec::new()
        };
        let variables = std::mem::replace(&mut self.variables, around);
        self.variables.extend(own);
        let top = std::mem::replace(&mut self.top, self.variables.len());
        let running = std::mem::replace(&mut self.running, function.file);
        let grown = self.grown;
        let values = self.call(function, args);
        // What it added to the variables is lost here, so its caller's answer isn't kept.
        self.grown = if self.grown < self.top { 0 } else { grown };
        self.running = running;
        self.top = top;
        self.variables = variables;
        values
    }

    /// Runs a script that another one uses: what it reads itself, its user reads.
    fn load(&mut self, file: usize) {
        self.module(file);
        let hits = self.modules[&file].1.clone();
        self.add_hits(&hits);
    }

    fn add_hits(&mut self, hits: &[String]) {
        for hit in hits {
            if !self.hits.contains(hit) {
                self.hits.push(hit.clone());
            }
        }
    }

    fn call_closure(&mut self, function: Function, args: &[Values]) -> Values {
        let key = (function, self.in_sight(function, args));
        if let Some((values, hits)) = self.closures.get(&key).cloned() {
            self.add_hits(&hits);
            return values;
        }
        let scope = self.variables.len();
        let grown = std::mem::replace(&mut self.grown, usize::MAX);
        let hits = std::mem::take(&mut self.hits);
        let values = self.enter(function, args);
        let own = std::mem::replace(&mut self.hits, hits);
        self.add_hits(&own);
        // One that adds to a variable around it has to run again.
        if self.grown >= scope {
            self.closures.insert(key, (values.clone(), own));
        }
        self.grown = self.grown.min(grown);
        values
    }

    /// A hash of `args` and of each variable that `function` can use, itself or by the
    /// functions it can call.
    fn in_sight(&mut self, function: Function, args: &[Values]) -> u64 {
        let mut hasher = DefaultHasher::new();
        args.hash(&mut hasher);
        let mut to_see = vec![function];
        args.iter().for_each(|arg| functions_in(arg, &mut to_see));
        let variables = std::mem::take(&mut self.variables);
        // The innermost of a name comes last, so it is the one kept.
        let known: HashMap<&str, &Values> = variables
            .iter()
            .map(|(name, values)| (name.as_str(), values))
            .collect();
        let mut seen = HashSet::new();
        let mut names = HashSet::new();
        while let Some(function) = to_see.pop() {
            if !seen.insert(function) {
                continue;
            }
            let script = self.source(function.file).script;
            for &name in self.words(function).iter() {
                if !names.insert(name) {
                    continue;
                }
                if let Some(&values) = known.get(name) {
                    if !values.is_empty() {
                        (name, values).hash(&mut hasher);
                        functions_in(values, &mut to_see);
                    }
                } else if script {
                    to_see.extend(self.repository.functions(function.file, None, name));
                }
            }
        }
        self.variables = variables;
        hasher.finish()
    }

    fn words(&mut self, function: Function) -> Rc<BTreeSet<&'a str>> {
        let source = self.source(function.file);
        let words = self.words.entry(function).or_insert_with(|| {
            let spans = [function.params, function.body];
            let tokens = spans.into_iter().flat_map(|(start, end)| start..end);
            // Its arguments decide its parameters, whatever has their names around it.
            let params = source.parts(function.params, true).into_iter();
            let params: BTreeSet<&str> = params
                .filter(|&(at, end)| {
                    source.is_word(at)
                        && (at + 1 == end || [":", "="].iter().any(|w| source.is(at + 1, w)))
                })
                .map(|(at, _)| source.lexed.word(at))
                .collect();
            let mut words = BTreeSet::new();
            for at in tokens {
                match source.lexed.tokens[at].kind {
                    Kind::Word => {
                        words.insert(source.lexed.word(at));
                    }
                    // A format string names variables too.
                    Kind::Text if !source.script => {
                        let named = source.lexed.word(at).split('{').skip(1);
                        words.extend(named.filter_map(|text| text.split([':', '}']).next()));
                    }
                    _ => {}
                }
            }
            words.retain(|word| !params.contains(word));
            Rc::new(words)
        });
        Rc::clone(words)
    }

    fn is_entry(&self, values: &Values) -> bool {
        let entry = |text: &String| text.starts_with(ROOT) && text.contains(ENTRY);
        all_texts(values).iter().any(entry)
    }

    fn enter(&mut self, function: Function, args: &[Values]) -> Values {
        let source = self.source(function.file);
        let scope = self.variables.len();
        let added = self.calls.insert(function);
        for (at, part) in source.parts(function.params, true).into_iter().enumerate() {
            if source.is(part.0, "...") {
                let rest = args.get(at..).unwrap_or_default().to_vec();
                let rest = Values::from([Value::Items(rest)]);
                self.bind(function.file, (part.0 + 1, part.1), &rest);
                continue;
            }
            let given = args.get(at).cloned().unwrap_or_default();
            let end = source.find(part.0, part.1, &[":", "="]);
            let default = end.filter(|&at| source.is(at, "="));
            let given = match default {
                Some(at) if given.is_empty() => self.expression(function.file, (at + 1, part.1)),
                _ => given,
            };
            self.bind(function.file, (part.0, end.unwrap_or(part.1)), &given);
        }
        let values = self.statements(function.file, function.body);
        self.variables.truncate(scope);
        if added {
            self.calls.remove(&function);
        }
        values
    }

    /// Gives the names of a pattern their values.
    fn bind(&mut self, file: usize, (start, end): Span, values: &Values) {
        let source = self.source(file);
        let mut at = start;
        while at < end
            && ["&", "&&", "mut", "ref", "|"]
                .iter()
                .any(|word| source.is(at, word))
        {
            at += 1;
        }
        if at >= end {
            return;
        }
        if source.is_word(at) && !source.is(at + 1, "::") {
            let next = at + 1;
            if next >= end || source.is(next, "@") || source.is(next, "|") {
                let name = source.lexed.word(at).to_owned();
                self.variables.push((name, values.clone()));
                return;
            }
        }
        while at < end && !source.opens(at) {
            at += 1;
        }
        if at >= end {
            return;
        }
        let inner = (at + 1, source.after(at) - 1);
        let fields = source.is(at, "{");
        let alone = at == start || !source.is_word(at - 1);
        for (item, (from, to)) in source.parts(inner, false).into_iter().enumerate() {
            let to = source.find(from, to, &["="]).unwrap_or(to);
            if fields {
                let name = source.lexed.word(from);
                let from = source.find(from, to, &[":"]).map_or(from, |at| at + 1);
                self.bind(file, (from, to), &field(values, name));
            } else if alone {
                let item = if source.is(from, "...") {
                    values.clone()
                } else {
                    field(values, &item.to_string())
                };
                self.bind(file, (from, to), &item);
            } else {
                self.bind(file, (from, to), values);
            }
        }
    }

    fn add_to(&mut self, name: &str, values: &Values) {
        if let Some(at) = self.variables.iter().rposition(|(is, _)| is == name) {
            let known = &mut self.variables[at].1;
            let before = known.len();
            known.extend(values.iter().cloned());
            if known.len() > before {
                self.grown = self.grown.min(at);
                self.growths += usize::from(at < self.top);
            }
        }
    }

    /// A block's statements in a scope of their own, and its value.
    fn block(&mut self, file: usize, span: Span) -> Values {
        let scope = self.variables.len();
        let values = self.statements(file, span);
        self.variables.truncate(scope);
        values
    }

    fn expression(&mut self, file: usize, span: Span) -> Values {
        self.statements(file, span)
    }

    /// Goes through statements: their value is the last one's, with those returned.
    fn statements(&mut self, file: usize, (start, end): Span) -> Values {
        let source = self.source(file);
        let top_level = self.top == usize::MAX;
        let mut returned = Values::new();
        let mut last = Values::new();
        let mut returns = false;
        let mut at = start;
        while at < end {
            if top_level && source.script {
                self.top = self.variables.len();
            }
            let word = match source.lexed.tokens[at].kind {
                Kind::Word | Kind::Punct => source.lexed.word(at),
                _ => "",
            };
            match word {
                ";" => {
                    if returns {
                        returned.append(&mut last);
                    }
                    last.clear();
                    returns = false;
                    at += 1;
                }
                "return" | "break" => {
                    returns = true;
                    at += 1;
                }
                "#" if source.is(at + 1, "[") => at = source.after(at + 1),
                "use" | "import" | "struct" | "enum" | "type" | "mod" if source.is_word(at + 1) => {
                    let stop = source.find(at, end, &[";", "{"]).unwrap_or(end);
                    at = if stop < end {
                        source.after(stop).max(stop + 1)
                    } else {
                        end
                    };
                    if source.is(stop, ";") {
                        at = stop + 1;
                    }
                }
                "import" if source.script && !source.is(at + 1, ".") && !source.is(at + 1, "(") => {
                    at = source.find(at, end, &[";"]).map_or(end, |at| at + 1);
                }
                "class" | "impl" | "trait" => {
                    at = source
                        .find(at, end, &["{"])
                        .map_or(end, |at| source.after(at));
                }
                "fn" | "function" if source.is_word(at + 1) => {
                    let body = source.find(at, end, &["{"]);
                    at = body.map_or(end, |at| source.after(at));
                }
                "let" | "const" | "var" | "static" => at = self.declaration(file, at, end),
                "for" => at = self.for_loop(file, at, end),
                "while" | "loop" => {
                    let body = source.find(at, end, &["{"]).unwrap_or(end - 1);
                    let after = source.after(body);
                    // Twice, for what its end gives its start.
                    for _ in 0..2 {
                        let scope = self.variables.len();
                        self.statements(file, (at + 1, body));
                        last.append(&mut self.block(file, (body + 1, after - 1)));
                        self.variables.truncate(scope);
                    }
                    at = after;
                }
                "match" if !source.script => {
                    let body = source.find(at + 1, end, &["{"]).unwrap_or(end - 1);
                    let matched = self.expression(file, (at + 1, body));
                    let after = source.after(body);
                    last.append(&mut self.arms(file, (body + 1, after - 1), &matched));
                    at = after;
                }
                "+" => {
                    let (right, next) = self.primary(file, at + 1, end);
                    let joined = self.joined(&last, &right, false, source.script);
                    last = self.check(file, at, joined);
                    at = next;
                }
                _ => {
                    let named = source.is_word(at) && source.is(at + 1, "=");
                    if named {
                        let stop = source.find(at, end, &[";", ","]).unwrap_or(end);
                        let values = self.expression(file, (at + 2, stop));
                        self.add_to(word, &values);
                        at = stop;
                    } else {
                        let (mut values, next) = self.primary(file, at, end);
                        last.append(&mut values);
                        at = next.max(at + 1);
                    }
                }
            }
        }
        if top_level {
            self.top = usize::MAX;
        }
        returned.append(&mut last);
        returned
    }

    /// `let`, `const` or `var` at `at`: gives its names their values, and says what is after it.
    fn declaration(&mut self, file: usize, at: usize, end: usize) -> usize {
        let source = self.source(file);
        let condition = at > 0
            && !source.script
            && ["if", "while", "&&", "("]
                .iter()
                .any(|word| source.is(at - 1, word));
        let stops: &[&str] = if condition { &["{", "&&"] } else { &[";"] };
        let equals = source.find(at, end, &["=", ";"]).unwrap_or(end);
        if !source.is(equals, "=") {
            self.bind(file, (at + 1, equals), &Values::new());
            return equals;
        }
        let stop = source.find(equals + 1, end, stops).unwrap_or(end);
        // `const a = 1, b = 2`, in a script.
        let parts = if source.script {
            source.parts((at + 1, stop), false)
        } else {
            vec![(at + 1, stop)]
        };
        for (from, to) in parts {
            let equals = source.find(from, to, &["="]).unwrap_or(to);
            let values = self.expression(file, ((equals + 1).min(to), to));
            let names = source.find(from, equals, &[":"]).unwrap_or(equals);
            self.bind(file, (from, names), &values);
        }
        stop
    }

    fn for_loop(&mut self, file: usize, at: usize, end: usize) -> usize {
        let source = self.source(file);
        let (names, over, body) = if source.script {
            if !source.is(at + 1, "(") {
                return at + 1;
            }
            let inner = (at + 2, source.after(at + 1) - 1);
            let Some(of) = source.find(inner.0, inner.1, &["of", "in"]) else {
                return at + 1;
            };
            ((inner.0 + 1, of), (of + 1, inner.1), source.after(at + 1))
        } else {
            let Some(of) = source.find(at, end, &["in"]) else {
                return at + 1;
            };
            let body = source.find(of, end, &["{"]).unwrap_or(end);
            ((at + 1, of), (of + 1, body), body)
        };
        let over = self.expression(file, over);
        let over = each(&over, source.script);
        let after = if source.is(body, "{") {
            source.after(body)
        } else {
            source.find(body, end, &[";"]).unwrap_or(end)
        };
        for _ in 0..2 {
            let scope = self.variables.len();
            self.bind(file, names, &over);
            self.block(file, (body, after));
            self.variables.truncate(scope);
        }
        after
    }

    fn arms(&mut self, file: usize, (start, end): Span, matched: &Values) -> Values {
        let source = self.source(file);
        let mut values = Values::new();
        let mut at = start;
        while let Some(arrow) = source.find(at, end, &["=>"]) {
            let guard = source.find(at, arrow, &["if"]).unwrap_or(arrow);
            let stop = if source.is(arrow + 1, "{") {
                source.after(arrow + 1)
            } else {
                source.find(arrow, end, &[","]).unwrap_or(end)
            };
            let scope = self.variables.len();
            self.bind(file, (at, guard), matched);
            self.expression(file, (guard, arrow));
            values.append(&mut self.block(file, (arrow + 1, stop)));
            self.variables.truncate(scope);
            at = if source.is(stop, ",") { stop + 1 } else { stop };
        }
        values
    }

    /// Each of `left` with each of `right` after it, as paths or as text.
    fn joined(&self, left: &Values, right: &Values, paths: bool, script: bool) -> Values {
        let mut found = Values::new();
        let rights = all_texts(right);
        for left in all_texts(left) {
            if right.is_empty() && left.starts_with(ROOT) {
                found.append(&mut value(&format!("{left}/{UNKNOWN}"), script));
            }
            // Only the start of the folder's path goes on; a whole one here isn't a folder.
            if !left.starts_with(ROOT) && !matches!(along(&left), Some(0 | 1)) {
                continue;
            }
            for right in &rights {
                let absolute = right.starts_with(ROOT) || (paths && right.starts_with('/'));
                let text = match (absolute, paths) {
                    (true, _) => right.clone(),
                    (_, true) => format!("{left}/{right}"),
                    _ => format!("{left}{right}"),
                };
                found.append(&mut value(&text, script));
            }
        }
        found
    }

    /// The values of what an argument list holds, one for each argument.
    fn args(&mut self, file: usize, span: Span) -> Vec<Values> {
        let source = self.source(file);
        let mut args = Vec::new();
        for (from, to) in source.parts(span, false) {
            if source.is(from, "...") {
                for value in self.expression(file, (from + 1, to)) {
                    match value {
                        Value::Items(items) => args.extend(items),
                        value => args.push(Values::from([value])),
                    }
                }
            } else {
                args.push(self.expression(file, (from, to)));
            }
        }
        args
    }

    /// Calls the closures among `values` with `given` for each parameter.
    fn invoke(&mut self, values: &Values, given: &Values) -> Values {
        let mut found = Values::new();
        for value in values {
            match value {
                Value::Function(function) => {
                    let args = vec![given.clone(); 3];
                    found.append(&mut self.call(*function, &args));
                }
                Value::Fields(fields) => {
                    for field in fields.values() {
                        found.append(&mut self.invoke(field, given));
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// Notes a Git command at the root that lists files, or is given the folder.
    fn git(&mut self, file: usize, at: usize, values: &BTreeSet<String>) {
        let lists = |text: &String| {
            GIT[1..].contains(&text.as_str()) || (!text.starts_with(ROOT) && along(text) == Some(2))
        };
        let root = values.contains(&ROOT.to_string());
        if root && values.contains(GIT[0]) && values.iter().any(lists) {
            self.hit(file, at, "git at the root");
        }
    }

    /// A read of what is at a relative path, which is under the root too.
    fn reads(&mut self, file: usize, at: usize, values: &Values) {
        for value in values {
            if let Value::Text(text) = value
                && !text.starts_with([ROOT, '/'])
                && along(text) == Some(2)
            {
                self.hit(file, at, text);
            }
        }
    }

    /// What is in the folders `values` name.
    fn entries(&mut self, file: usize, at: usize, values: &Values) -> Values {
        let script = self.source(file).script;
        let mut found = Values::new();
        for text in all_texts(values) {
            // Two levels down is as far as the folder goes, so a walk ends there.
            if text.starts_with(ROOT) && text.matches(ENTRY).count() < 2 {
                found.append(&mut value(&format!("{text}/{ENTRY}"), script));
            }
        }
        self.check(file, at, found)
    }

    /// One value with what follows it: its fields, methods and calls.
    fn primary(&mut self, file: usize, at: usize, end: usize) -> (Values, usize) {
        let source = self.source(file);
        if at >= end {
            return (Values::new(), end);
        }
        let start = at;
        let mut variable = None;
        let (mut values, mut at) = match source.lexed.tokens[at].kind {
            Kind::Text | Kind::Chunk => (value(&source.lexed.string(at), source.script), at + 1),
            Kind::Other => (Values::new(), at + 1),
            Kind::Punct => self.bracket(file, at, end),
            Kind::Word => {
                variable = Some(source.lexed.word(at));
                self.name(file, at, end)
            }
        };
        let mut used = all_texts(&values);
        while at < end {
            if source.is(at, "?") && !source.script {
                at += 1;
            } else if (source.is(at, ".") || source.is(at, "?.")) && source.is_word(at + 1) {
                let name = source.lexed.word(at + 1);
                let mut open = at + 2;
                if source.is(open, "::") {
                    open = source.after_types(open + 1);
                }
                if open < end && source.is(open, "(") {
                    let args = self.args(file, (open + 1, source.after(open) - 1));
                    args.iter().for_each(|arg| texts(arg, &mut used));
                    let on = (at == start + 1).then_some(variable).flatten();
                    values = self.method(file, at + 1, on, &values, name, &args);
                    at = source.after(open);
                } else {
                    values = field(&values, name);
                    at += 2;
                }
            } else if source.is(at, "(") {
                let args = self.args(file, (at + 1, source.after(at) - 1));
                args.iter().for_each(|arg| texts(arg, &mut used));
                values = self.called(file, at, &values, &args);
                at = source.after(at);
            } else if source.is(at, "[") {
                self.args(file, (at + 1, source.after(at) - 1));
                values = each(&values, source.script);
                at = source.after(at);
            } else {
                break;
            }
        }
        if used.len() > 1 {
            self.git(file, start, &used);
        }
        (values, at)
    }

    fn called(&mut self, file: usize, at: usize, values: &Values, args: &[Values]) -> Values {
        let _ = (file, at);
        let mut found = Values::new();
        for value in values {
            if let Value::Function(function) = value {
                found.append(&mut self.call(*function, args));
            }
        }
        found
    }

    /// A value that starts with a bracket or another sign.
    fn bracket(&mut self, file: usize, at: usize, end: usize) -> (Values, usize) {
        let source = self.source(file);
        if (at > 0 && source.is(at, "||") || source.is(at, "|"))
            && let Some(closure) = self.closure(file, at, end)
        {
            return closure;
        }
        if !source.opens(at) {
            return (Values::new(), at + 1);
        }
        let after = source.after(at).min(end);
        let inner = (at + 1, after - 1);
        match source.lexed.word(at) {
            "`" => {
                let mut said = Values::from([Value::Text(String::new())]);
                let mut texts = vec![String::new()];
                let mut part = inner.0;
                while part < inner.1 {
                    let (next, to) = if source.opens(part) {
                        let to = source.after(part);
                        let values = self.expression(file, (part + 1, to - 1));
                        (all_texts(&values).into_iter().collect::<Vec<_>>(), to)
                    } else {
                        (vec![source.lexed.string(part)], part + 1)
                    };
                    texts = spelled(&texts, &next);
                    part = to;
                }
                said.clear();
                for text in texts {
                    said.append(&mut value(&text, true));
                }
                (self.check(file, at, said), after)
            }
            "(" if source.script && source.is(after, "=>") => self.arrow(file, inner, after, end),
            "(" | "[" => {
                let parts = source.parts(inner, false);
                let items = if source.script {
                    source.is(at, "[")
                } else {
                    source.is(at, "(") && source.find(inner.0, inner.1, &[","]).is_some()
                };
                if items {
                    let items = self.args(file, inner);
                    if items.iter().all(BTreeSet::is_empty) {
                        return (Values::new(), after);
                    }
                    return (Values::from([Value::Items(items)]), after);
                }
                let mut values = Values::new();
                for part in parts {
                    values.append(&mut self.expression(file, part));
                }
                (values, after)
            }
            "{" => {
                let named =
                    source.lexed.tokens[inner.0].kind == Kind::Text || source.is_word(inner.0);
                let fields = source.is(inner.0, "...")
                    || (named
                        && [":", ",", "}"]
                            .iter()
                            .any(|word| source.is(inner.0 + 1, word)));
                if fields && (source.script || source.lexed.tokens[inner.0].kind == Kind::Text) {
                    return (self.fields(file, inner), after);
                }
                (self.block(file, inner), after)
            }
            _ => (self.block(file, inner), after),
        }
    }

    fn fields(&mut self, file: usize, span: Span) -> Values {
        let source = self.source(file);
        let mut fields = BTreeMap::new();
        for (from, to) in source.parts(span, false) {
            if source.is(from, "...") || source.is(from, "..") {
                for value in self.expression(file, (from + 1, to)) {
                    if let Value::Fields(more) = value {
                        fields.extend(more);
                    }
                }
                continue;
            }
            let name = match source.lexed.tokens[from].kind {
                Kind::Text => source.lexed.string(from),
                _ => source.lexed.word(from).to_owned(),
            };
            let from = source.find(from, to, &[":"]).map_or(from, |at| at + 1);
            let values = self.expression(file, (from, to));
            if !values.is_empty() {
                fields.insert(name, values);
            }
        }
        if fields.is_empty() {
            return Values::new();
        }
        Values::from([Value::Fields(fields)])
    }

    /// A Rust closure at `at`, or none when the `|` there isn't one.
    fn closure(&mut self, file: usize, at: usize, end: usize) -> Option<(Values, usize)> {
        let source = self.source(file);
        if source.script {
            return None;
        }
        let before = at.checked_sub(1);
        let starts = before.is_none_or(|before| {
            source.lexed.tokens[before].kind == Kind::Punct
                && ![")", "]", "}", "?"].contains(&source.lexed.word(before))
                || ["move", "return", "async", "else"]
                    .iter()
                    .any(|word| source.is(before, word))
        });
        if !starts {
            return None;
        }
        let params = if source.is(at, "||") {
            (at, at)
        } else {
            (at + 1, source.find(at + 1, end, &["|"])?)
        };
        let mut body = params.1 + 1;
        if source.is(body, "->") {
            body = source.find(body, end, &["{"])?;
        }
        let stop = if source.is(body, "{") {
            source.after(body)
        } else {
            source.find(body, end, &[",", ";"]).unwrap_or(end)
        };
        Some((
            Values::from([Value::Function(Function {
                file,
                params,
                body: (body, stop),
                top: false,
            })]),
            stop,
        ))
    }

    fn arrow(&mut self, file: usize, params: Span, arrow: usize, end: usize) -> (Values, usize) {
        let source = self.source(file);
        let body = arrow + 1;
        let (span, stop) = if source.is(body, "{") {
            ((body + 1, source.after(body) - 1), source.after(body))
        } else {
            let stop = source.find(body, end, &[",", ";"]).unwrap_or(end);
            ((body, stop), stop)
        };
        let function = Function {
            file,
            params,
            body: span,
            // With no variables but the script's own around it, it uses only those.
            top: self.variables.len() == self.top,
        };
        (Values::from([Value::Function(function)]), stop)
    }

    /// A value that starts with a name: a variable, a constant, a call, a macro or a struct.
    fn name(&mut self, file: usize, at: usize, end: usize) -> (Values, usize) {
        let source = self.source(file);
        let script = source.script;
        if script {
            if source.is(at + 1, "=>") {
                return self.arrow(file, (at, at + 1), at + 1, end);
            }
            if source.is(at, "function")
                && let Some(open) = source.find(at, end, &["("])
                && let Some(function) = source.function(file, open, 1)
            {
                let function = Values::from([Value::Function(function)]);
                return (function, source.after(function_body(source, open)));
            }
            if source.is(at, "new") || source.is(at, "async") || source.is(at, "await") {
                return self.primary(file, at + 1, end);
            }
        }
        let (mut last, mut module) = (at, None);
        while source.is(last + 1, "::") {
            if source.is(last + 2, "<") {
                let after = source.after_types(last + 2);
                if !source.is(after, "::") {
                    return self.plain(file, module, last, after, end);
                }
                module = Some(source.lexed.word(last));
                last = after + 1;
                continue;
            }
            if !source.is_word(last + 2) {
                break;
            }
            module = Some(source.lexed.word(last));
            last += 2;
        }
        self.plain(file, module, last, last + 1, end)
    }

    /// The name at `at`, after `module::` if it has one, with `next` after it.
    fn plain(
        &mut self,
        file: usize,
        module: Option<&'a str>,
        at: usize,
        next: usize,
        end: usize,
    ) -> (Values, usize) {
        let source = self.source(file);
        let script = source.script;
        let name = source.lexed.word(at);
        let root = |path: &str| value(&format!("{ROOT}/{path}"), true);
        let folder = source
            .path
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder);
        if script && name == "__dirname" {
            return (root(folder), next);
        }
        if script && name == "import" && source.is(next, ".") {
            let dirname = source.is(next + 3, "dirname");
            let path = if dirname { folder } else { &source.path };
            return (root(path), next + 4);
        }
        if next < end && !script && source.is(next, "!") && next + 1 < end && source.opens(next + 1)
        {
            let inner = (next + 2, source.after(next + 1) - 1);
            return (self.macro_call(file, at, name, inner), inner.1 + 1);
        }
        if next < end && source.is(next, "(") {
            let args = self.args(file, (next + 1, source.after(next) - 1));
            let values = self.function_call(file, at, module, name, &args);
            let mut used = BTreeSet::new();
            args.iter().for_each(|arg| texts(arg, &mut used));
            self.git(file, at, &used);
            return (values, source.after(next));
        }
        let upper = name.starts_with(|c: char| c.is_ascii_uppercase());
        if next < end && !script && upper && source.is(next, "{") {
            let inner = (next + 1, source.after(next) - 1);
            let named = source.is_word(inner.0)
                && [":", ",", "}"]
                    .iter()
                    .any(|word| source.is(inner.0 + 1, word));
            if named {
                return (self.fields(file, inner), source.after(next));
            }
        }
        if module.is_none() {
            let known = self.variables.iter().rev().find(|(is, _)| is == name);
            // The line that requires a name binds it to nothing.
            let required = script && source.imports.contains_key(name);
            if let Some((_, values)) = known.filter(|(_, is)| !required || !is.is_empty()) {
                return (values.clone(), next);
            }
        }
        if script {
            let values = self.script_name(file, name);
            // A whole module, by the name after it.
            if values.is_empty()
                && source.is(next, ".")
                && source.is_word(next + 1)
                && let Some((module, _)) = source.imports.get(name)
            {
                return (self.exported(module, source.lexed.word(next + 1)), next + 2);
            }
            return (values, next);
        }
        let mut values = Values::new();
        if upper || module.is_some() {
            for (of, span) in self.repository.constants(file, module, name) {
                values.append(&mut self.constant(of, span));
            }
        }
        (values, next)
    }

    /// A name a script has from another one, or a function given by its name.
    fn script_name(&mut self, file: usize, name: &str) -> Values {
        let functions = self.repository.functions(file, None, name);
        if !functions.is_empty() {
            return functions.into_iter().map(Value::Function).collect();
        }
        match self.source(file).imports.get(name) {
            Some((module, name)) => self.exported(module, name),
            None => Values::new(),
        }
    }

    /// What the script `module` has as `name`.
    fn exported(&mut self, module: &str, name: &str) -> Values {
        let Some(&from) = self.repository.paths.get(module) else {
            return Values::new();
        };
        self.load(from);
        let functions = self.repository.functions(from, None, name);
        if !functions.is_empty() {
            return functions.into_iter().map(Value::Function).collect();
        }
        let variables = &self.modules[&from].0;
        let known = variables.iter().rev().find(|(is, _)| is == name);
        known.map(|(_, values)| values.clone()).unwrap_or_default()
    }

    fn constant(&mut self, file: usize, span: Span) -> Values {
        if !self.constants.contains_key(&(file, span)) {
            self.constants.insert((file, span), Answer::default());
            let hits = std::mem::take(&mut self.hits);
            let variables = std::mem::take(&mut self.variables);
            let values = self.expression(file, span);
            self.variables = variables;
            let own = std::mem::replace(&mut self.hits, hits);
            self.constants.insert((file, span), (values, own));
        }
        let (values, hits) = self.constants[&(file, span)].clone();
        self.hits.extend(hits);
        values
    }

    fn macro_call(&mut self, file: usize, at: usize, name: &str, inner: Span) -> Values {
        let source = self.source(file);
        let text = |at: usize| {
            let is = at < inner.1 && source.lexed.tokens[at].kind == Kind::Text;
            is.then(|| source.lexed.string(at))
        };
        match name {
            "env" if text(inner.0).as_deref() == Some("CARGO_MANIFEST_DIR") => {
                Values::from([Value::Text(ROOT.to_string())])
            }
            "include_str" | "include_bytes" | "include" => {
                if let Some(path) = text(inner.0) {
                    let folder = source
                        .path
                        .rsplit_once('/')
                        .map_or("", |(folder, _)| folder);
                    let path = value(&format!("{ROOT}/{folder}/{path}"), false);
                    self.check(file, at, path);
                } else {
                    self.args(file, inner);
                }
                Values::new()
            }
            "concat" | "format" => {
                let mut said = vec![String::new()];
                let parts = source.parts(inner, false);
                let format = text(inner.0).filter(|_| name == "format");
                let pieces = match &format {
                    Some(format) => self.format(file, format, &parts[1..]),
                    None => parts.iter().map(|&part| self.piece(file, part)).collect(),
                };
                for piece in pieces {
                    said = spelled(&said, &piece);
                }
                let mut values = Values::new();
                for text in said {
                    values.append(&mut value(&text, false));
                }
                self.check(file, at, values)
            }
            _ => {
                let mut values = Values::new();
                for part in self.args(file, inner) {
                    values.extend(part);
                }
                values
            }
        }
    }

    /// What one part of a string says: itself, or the values it may have.
    fn piece(&mut self, file: usize, part: Span) -> Vec<String> {
        let source = self.source(file);
        if part.1 == part.0 + 1 && source.lexed.tokens[part.0].kind == Kind::Text {
            return vec![source.lexed.string(part.0)];
        }
        all_texts(&self.expression(file, part))
            .into_iter()
            .collect()
    }

    fn format(&mut self, file: usize, format: &str, args: &[Span]) -> Vec<Vec<String>> {
        let source = self.source(file);
        let mut given: HashMap<String, Vec<String>> = HashMap::new();
        for (at, &(from, to)) in args.iter().enumerate() {
            let named = source.is_word(from) && source.is(from + 1, "=");
            let (name, from) = if named {
                (source.lexed.word(from).to_owned(), from + 2)
            } else {
                (at.to_string(), from)
            };
            let piece = self.piece(file, (from, to));
            given.insert(name, piece);
        }
        let mut pieces = Vec::new();
        let (mut rest, mut position) = (format, 0);
        while let Some(open) = rest.find('{') {
            pieces.push(vec![rest[..open].to_owned()]);
            rest = &rest[open + 1..];
            if let Some(after) = rest.strip_prefix('{') {
                rest = after;
                continue;
            }
            let close = rest.find('}').unwrap_or(rest.len());
            let mut name = rest[..close].split(':').next().unwrap().to_owned();
            rest = rest.get(close + 1..).unwrap_or_default();
            if name.is_empty() {
                name = position.to_string();
                position += 1;
            }
            let piece = given.get(&name).cloned().unwrap_or_else(|| {
                let known = self.variables.iter().rev().find(|(is, _)| *is == name);
                if let Some((_, values)) = known {
                    return all_texts(values).into_iter().collect();
                }
                let constants = self.repository.constants(file, None, &name);
                let values = constants
                    .into_iter()
                    .flat_map(|(of, span)| self.constant(of, span));
                all_texts(&values.collect()).into_iter().collect()
            });
            pieces.push(piece);
        }
        pieces.push(vec![rest.to_owned()]);
        pieces
    }

    fn function_call(
        &mut self,
        file: usize,
        at: usize,
        module: Option<&str>,
        name: &str,
        args: &[Values],
    ) -> Values {
        let source = self.source(file);
        let script = source.script;
        let first = args.first().cloned().unwrap_or_default();
        if module.is_none() {
            let known = self.variables.iter().rev().find(|(is, _)| is == name);
            let known = known.map(|(_, values)| values.clone());
            if let Some(known) = known.filter(has_function) {
                return self.called(file, at, &known, args);
            }
        }
        if script {
            let own = self.script_name(file, name);
            if has_function(&own) {
                return self.called(file, at, &own, args);
            }
        }
        if ["tempdir_in", "mkdtempSync", "tempfile_in"].contains(&name) {
            return Values::new();
        }
        let files = matches!(module, Some("fs" | "File")) || script;
        let imported = source
            .imports
            .get(name)
            .is_some_and(|(from, _)| from == "fs");
        if READS.contains(&name) && (files || imported) {
            return self.read(file, at, name, args);
        }
        if name == "current_dir" && matches!(module, Some("env")) {
            return Values::from([Value::Text(ROOT.to_string())]);
        }
        if script {
            match name {
                "require" => {
                    let required = source.imports.values().map(|(module, _)| module);
                    let required: Vec<usize> = required
                        .filter_map(|module| self.repository.paths.get(module.as_str()).copied())
                        .collect();
                    for module in required {
                        let hit = self.module(module);
                        self.hits.extend(hit);
                    }
                    return Values::new();
                }
                "URL" if args.len() > 1 => {
                    let from = self.parent(&args[1]);
                    let joined = self.joined(&from, &first, true, true);
                    return self.check(file, at, joined);
                }
                "join" | "resolve" => return self.join_all(file, at, args),
                "dirname" => return self.parent(&first),
                _ => {}
            }
        }
        let functions = self.repository.functions(file, module, name);
        if !functions.is_empty() {
            let mut values = Values::new();
            for function in functions {
                values.append(&mut self.call(function, args));
            }
            return values;
        }
        // Something the repository doesn't have: a wrapper around its arguments, most often.
        let mut values = Values::new();
        for arg in args {
            values.append(&mut self.invoke(arg, &Values::new()));
            values.append(&mut without_functions(arg));
        }
        values
    }

    fn join_all(&mut self, file: usize, at: usize, args: &[Values]) -> Values {
        let mut path = args.first().cloned().unwrap_or_default();
        for arg in args.iter().skip(1) {
            path = self.joined(&path, arg, true, true);
        }
        self.check(file, at, path)
    }

    fn parent(&self, values: &Values) -> Values {
        let texts = all_texts(values);
        texts
            .iter()
            .flat_map(|text| value(&format!("{text}/.."), true))
            .collect()
    }

    fn read(&mut self, file: usize, at: usize, name: &str, args: &[Values]) -> Values {
        let first = args.first().cloned().unwrap_or_default();
        self.reads(file, at, &first);
        if ["read_dir", "readdir", "readdirSync"].contains(&name) {
            return self.entries(file, at, &first);
        }
        Values::new()
    }

    /// `values.name(args)`, `on` the variable's name when it is one.
    fn method(
        &mut self,
        file: usize,
        at: usize,
        on: Option<&str>,
        values: &Values,
        name: &str,
        args: &[Values],
    ) -> Values {
        let source = self.source(file);
        let script = source.script;
        let first = args.first().cloned().unwrap_or_default();
        if script && matches!(on, Some("fs" | "fsp")) && READS.contains(&name) {
            return self.read(file, at, name, args);
        }
        if script && matches!(on, Some("path" | "posix")) {
            return match name {
                "join" | "resolve" => self.join_all(file, at, args),
                "dirname" => self.parent(&first),
                "basename" | "relative" | "extname" => Values::new(),
                _ => first,
            };
        }
        if script && on == Some("process") && name == "cwd" {
            return Values::from([Value::Text(ROOT.to_string())]);
        }
        match name {
            "join" if !script => {
                let joined = self.joined(values, &first, true, script);
                return self.check(file, at, joined);
            }
            "read_dir" | "exists" | "is_file" | "is_dir" => {
                self.reads(file, at, values);
                let lists = name == "read_dir";
                return if lists {
                    self.entries(file, at, values)
                } else {
                    Values::new()
                };
            }
            "parent" if !script => return self.parent(values),
            "file_name" | "strip_prefix" | "contains" | "is_empty" | "len" => {
                return Values::new();
            }
            "push" | "extend" | "insert" | "arg" | "args" | "current_dir" | "push_str" => {
                // Kept as items: a name pushed to a path the scan doesn't know isn't a path.
                let mut added = Values::new();
                for arg in args.iter().filter(|arg| !arg.is_empty()) {
                    let rooted = |value: &&Value| matches!(value, Value::Text(text) if text.starts_with(ROOT));
                    added.extend(arg.iter().filter(rooted).cloned());
                    added.insert(Value::Items(vec![arg.clone()]));
                }
                if let Some(on) = on {
                    if name.starts_with("push") && !script {
                        let paths = name == "push";
                        let mut path = self.joined(values, &first, paths, script);
                        path = self.check(file, at, path);
                        added.append(&mut path);
                    }
                    self.add_to(on, &added);
                }
                added.extend(values.iter().cloned());
                return added;
            }
            _ => {}
        }
        let own = field(values, name);
        if own != *values && has_function(&own) {
            return self.called(file, at, &own, args);
        }
        let rooted = |values: &Values| all_texts(values).iter().any(|text| text.starts_with(ROOT));
        if !script {
            let files = self.repository.methods.get(name);
            let follows = files.is_some_and(|files| {
                files.contains(&file)
                    || (files.len() == 1 && (rooted(values) || args.iter().any(rooted)))
            });
            if follows {
                let files = files.unwrap();
                let of = if files.contains(&file) {
                    file
                } else {
                    *files.first().unwrap()
                };
                let mut given = vec![values.clone()];
                given.extend(args.iter().cloned());
                let mut found = Values::new();
                let source = self.source(of);
                let methods = source.functions[name]
                    .iter()
                    .filter(|(of, function)| !of.is_empty() && source.takes_self(function));
                for (_, function) in methods {
                    found.append(&mut self.call(*function, &given));
                }
                return found;
            }
        }
        let mut found = without_functions(values);
        let passed = each(values, script);
        for arg in args {
            found.append(&mut self.invoke(arg, &passed));
            if ["unwrap_or", "chain", "or", "concat"].contains(&name) {
                found.append(&mut without_functions(arg));
            }
        }
        found
    }
}

/// Where the body of the function whose parameters open at `open` starts.
fn function_body(source: &Source, open: usize) -> usize {
    let after = source.after(open);
    source
        .find(after, source.lexed.tokens.len(), &["{"])
        .unwrap_or(after)
}

/// Each text with each of `next` after it, or with text the scan doesn't know.
fn spelled(texts: &[String], next: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for text in texts.iter().take(50) {
        if next.is_empty() {
            found.push(format!("{text}{UNKNOWN}"));
        }
        for next in next.iter().take(50) {
            found.push(format!("{text}{next}"));
        }
    }
    found
}
