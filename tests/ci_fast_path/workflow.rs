//! Which jobs of a GitHub Actions workflow run for an event, and how they end: the workflow's
//! YAML, the expressions of its conditions, and the order its jobs need each other in.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

// The YAML the workflows use: maps and lists by indentation, flow lists of plain words, quoted
// and plain scalars, block scalars, anchors and aliases. Scalars stay text.

struct Yaml<'a> {
    lines: Vec<&'a str>,
    at: usize,
    anchors: HashMap<String, Value>,
}

pub fn yaml(text: &str) -> Value {
    let mut yaml = Yaml {
        lines: text.lines().collect(),
        at: 0,
        anchors: HashMap::new(),
    };
    let value = yaml.block(0);
    assert!(yaml.next().is_none(), "unread YAML at line {}", yaml.at + 1);
    value
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// A line's key and the rest of it, if it starts a map's entry.
fn entry(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once(':')?;
    let word = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    (key.chars().all(word) && (rest.is_empty() || rest.starts_with(' ')))
        .then(|| (key, rest.trim()))
}

impl Yaml<'_> {
    /// The next line that isn't blank or a comment, without passing it.
    fn next(&mut self) -> Option<String> {
        while let Some(line) = self.lines.get(self.at) {
            let text = line.trim();
            if !text.is_empty() && !text.starts_with('#') {
                return Some((*line).to_owned());
            }
            self.at += 1;
        }
        None
    }

    /// The map or list whose lines start at `at_least` spaces or more.
    fn block(&mut self, at_least: usize) -> Value {
        let Some(first) = self.next().filter(|line| indent(line) >= at_least) else {
            return Value::Null;
        };
        let depth = indent(&first);
        if first.trim_start().starts_with("- ") {
            let mut items = Vec::new();
            while let Some(line) = self.next() {
                let Some(item) = line[indent(&line)..].strip_prefix("- ") else {
                    break;
                };
                if indent(&line) != depth {
                    break;
                }
                if entry(item).is_some() {
                    let entry = format!("{}{item}", " ".repeat(depth + 2));
                    items.push(self.map(depth + 2, Some(entry)));
                } else {
                    self.at += 1;
                    items.push(self.scalar(item.trim(), depth));
                }
            }
            return Value::Array(items);
        }
        self.map(depth, None)
    }

    /// The map at `depth`, its first line `first` when a list's item starts it.
    fn map(&mut self, depth: usize, mut first: Option<String>) -> Value {
        let mut map = Map::new();
        while let Some(line) = first.take().or_else(|| self.next()) {
            if indent(&line) != depth || line.trim_start().starts_with("- ") {
                assert!(indent(&line) < depth, "line {}: {line}", self.at + 1);
                break;
            }
            let (key, rest) =
                entry(line.trim()).unwrap_or_else(|| panic!("line {}: {line}", self.at + 1));
            self.at += 1;
            let value = self.scalar(rest, depth);
            assert!(map.insert(key.to_owned(), value).is_none(), "{key} twice");
        }
        Value::Object(map)
    }

    /// A key's or an item's value: what follows it on its line, and the lines under it.
    fn scalar(&mut self, text: &str, depth: usize) -> Value {
        if let Some(rest) = text.strip_prefix('&') {
            let (name, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let value = self.scalar(rest.trim(), depth);
            self.anchors.insert(name.to_owned(), value.clone());
            return value;
        }
        if let Some(name) = text.strip_prefix('*') {
            return self.anchors[name].clone();
        }
        if ["|", "|-", ">", ">-"].contains(&text) {
            return Value::String(self.block_scalar(text, depth));
        }
        if text.is_empty() {
            return self.block(depth + 1);
        }
        for quote in ['\'', '"'] {
            if let Some(rest) = text.strip_prefix(quote) {
                let end = rest.find(quote).expect("a closed quote");
                return Value::String(rest[..end].to_owned());
            }
        }
        let text = text.split(" #").next().unwrap().trim();
        if let Some(items) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            let items = items.split(',').map(|item| self.scalar(item.trim(), depth));
            return Value::Array(items.collect());
        }
        Value::String(text.to_owned())
    }

    fn block_scalar(&mut self, style: &str, depth: usize) -> String {
        let mut lines: Vec<&str> = Vec::new();
        while let Some(line) = self.lines.get(self.at) {
            if !line.trim().is_empty() && indent(line) <= depth {
                break;
            }
            lines.push(line);
            self.at += 1;
        }
        let inner = lines
            .iter()
            .find(|line| !line.trim().is_empty())
            .map_or(0, |line| indent(line));
        let lines: Vec<&str> = lines
            .iter()
            .map(|line| line.get(inner..).unwrap_or_default())
            .collect();
        let text = lines.join(if style.starts_with('>') { " " } else { "\n" });
        let end = if style.ends_with('-') { "" } else { "\n" };
        format!("{}{end}", text.trim_end())
    }
}

// Expressions.

/// What a condition reads: its context's values by name, a list for `labels.*.name`, and how
/// the jobs or steps before it ended.
#[derive(Clone, Default)]
struct Context {
    values: HashMap<String, Value>,
    failed: bool,
    passed: bool,
    /// The job has the repository's files, so hashFiles() finds some.
    checked_out: bool,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// GitHub's ==: text without regard to case, null as '', and a boolean only to a boolean (as a
/// number, text that isn't one equals nothing).
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Bool(_), _) | (_, Value::Bool(_)) => false,
        _ => text(a).eq_ignore_ascii_case(&text(b)),
    }
}

fn tokens(expression: &str) -> Vec<String> {
    let pattern = r"'(?:[^']|'')*'|&&|\|\||[!=]=|[!(),]|[\w.*-]+|\S";
    regex::Regex::new(pattern)
        .unwrap()
        .find_iter(expression)
        .map(|token| token.as_str().to_owned())
        .collect()
}

struct Expression<'a> {
    tokens: Vec<String>,
    at: usize,
    context: &'a Context,
}

impl Expression<'_> {
    fn eat(&mut self, token: &str) -> bool {
        let found = self.tokens.get(self.at).is_some_and(|t| t == token);
        self.at += usize::from(found);
        found
    }

    fn or(&mut self) -> Value {
        let mut left = self.and();
        while self.eat("||") {
            let right = self.and();
            if !truthy(&left) {
                left = right;
            }
        }
        left
    }

    fn and(&mut self) -> Value {
        let mut left = self.compare();
        while self.eat("&&") {
            let right = self.compare();
            if truthy(&left) {
                left = right;
            }
        }
        left
    }

    fn compare(&mut self) -> Value {
        let left = self.unary();
        for (operator, wanted) in [("==", true), ("!=", false)] {
            if self.eat(operator) {
                let right = self.unary();
                return Value::Bool(equal(&left, &right) == wanted);
            }
        }
        left
    }

    fn unary(&mut self) -> Value {
        if self.eat("!") {
            return Value::Bool(!truthy(&self.unary()));
        }
        let token = self.tokens.get(self.at).cloned().expect("a value");
        self.at += 1;
        if token == "(" {
            let value = self.or();
            assert!(self.eat(")"), "a ) in {:?}", self.tokens);
            return value;
        }
        if let Some(quoted) = token.strip_prefix('\'') {
            return Value::String(quoted[..quoted.len() - 1].replace("''", "'"));
        }
        if !self.eat("(") {
            let value = self.context.values.get(&token);
            return value.cloned().unwrap_or(Value::Null);
        }
        let mut args = Vec::new();
        while !self.eat(")") {
            args.push(self.or());
            self.eat(",");
        }
        let lower = |at: usize| text(&args[at]).to_lowercase();
        Value::Bool(match token.as_str() {
            "always" => true,
            // No run here is cancelled as a whole.
            "cancelled" => false,
            "failure" => self.context.failed,
            "success" => self.context.passed,
            "startsWith" => lower(0).starts_with(&lower(1)),
            "contains" => match &args[0] {
                Value::Array(items) => items.iter().any(|item| equal(item, &args[1])),
                _ => lower(0).contains(&lower(1)),
            },
            "hashFiles" => {
                let hash = if self.context.checked_out {
                    "a hash"
                } else {
                    ""
                };
                return Value::String(hash.to_owned());
            }
            other => panic!("the function {other}"),
        })
    }
}

fn evaluate(expression: &str, context: &Context) -> Value {
    let expression = expression.trim();
    let inner = expression
        .strip_prefix("${{")
        .and_then(|inner| inner.strip_suffix("}}"))
        .unwrap_or(expression);
    let mut parsed = Expression {
        tokens: tokens(inner),
        at: 0,
        context,
    };
    let value = parsed.or();
    assert_eq!(parsed.at, parsed.tokens.len(), "all of {expression}");
    value
}

/// Whether a job or step with this `if:` runs: without a status function in it, only after
/// success().
fn runs(condition: &Value, context: &Context) -> bool {
    let condition = condition.as_str().unwrap_or("success()");
    let status = ["always(", "cancelled(", "failure(", "success("];
    let has_status = status.iter().any(|function| condition.contains(function));
    (has_status || context.passed) && truthy(&evaluate(condition, context))
}

/// The value of an `env:` or `outputs:` entry: its one expression, or its text.
fn value(entry: &Value, context: &Context) -> Value {
    let entry = text(entry);
    if entry.trim().starts_with("${{") {
        Value::String(text(&evaluate(&entry, context)))
    } else {
        Value::String(entry)
    }
}

// Runs.

/// What starts a run, and how some of its jobs end.
#[derive(Clone, Default)]
pub struct Event {
    pub name: &'static str,
    pub git_ref: &'static str,
    /// The branch the pull request goes into.
    pub base: &'static str,
    pub action: Option<&'static str>,
    /// The label a `labeled` event adds.
    pub label: Option<&'static str>,
    pub labels: Vec<&'static str>,
    /// The files the pull request changes: a renamed one by both its paths.
    pub files: Vec<String>,
    /// What scripts/ci_version_bump.py says of the change, if it says anything.
    pub version_bump: Option<&'static str>,
    /// How jobs that run end, when not as their steps say or passed. `skipped` skips one.
    pub ends: BTreeMap<&'static str, &'static str>,
    /// The changes job gives no outputs, however it ends.
    pub no_outputs: bool,
}

pub struct Run {
    pub results: BTreeMap<String, String>,
    /// The steps each job ran: their names, or the actions of those without one.
    pub steps: BTreeMap<String, Vec<String>>,
}

impl Run {
    pub fn ran(&self) -> BTreeSet<String> {
        self.results
            .iter()
            .filter(|(_, result)| *result != "skipped")
            .map(|(job, _)| job.clone())
            .collect()
    }
}

pub fn needs(job: &Value) -> Vec<String> {
    match &job["needs"] {
        Value::Null => Vec::new(),
        Value::Array(jobs) => jobs.iter().map(text).collect(),
        job => vec![text(job)],
    }
}

/// Whether a changed file matches one of the paths-filter action's patterns.
fn matches(pattern: &str, file: &str) -> bool {
    if let Some(pattern) = pattern.strip_prefix('!') {
        return !matches(pattern, file);
    }
    if pattern == "**" {
        return true;
    }
    let folder = pattern.strip_suffix("/**");
    assert!(
        !folder.unwrap_or(pattern).contains(['*', '?', '[', '{']),
        "{pattern}: a pattern this doesn't know"
    );
    folder.map_or(file == pattern, |folder| {
        file.strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// The outputs of a step that uses dorny/paths-filter: each filter true when a changed file
/// matches one of its patterns, or all of them with `predicate-quantifier: every`.
fn filter_outputs(step: &Value, files: &[String]) -> BTreeMap<String, Value> {
    let every = match step["with"]["predicate-quantifier"].as_str() {
        None | Some("some") => false,
        Some("every") => true,
        Some(other) => panic!("the quantifier {other}"),
    };
    let filters = yaml(step["with"]["filters"].as_str().expect("filters"));
    let filters = filters.as_object().expect("a map of filters");
    filters
        .iter()
        .map(|(name, patterns)| {
            let patterns: Vec<String> = patterns.as_array().unwrap().iter().map(text).collect();
            let found = files.iter().any(|file| {
                let mut matched = patterns.iter().map(|pattern| matches(pattern, file));
                if every {
                    matched.all(|matched| matched)
                } else {
                    matched.any(|matched| matched)
                }
            });
            (name.clone(), Value::String(found.to_string()))
        })
        .collect()
}

/// Whether the changes jobs' own step finds only skills among `files`, as its script does, which
/// `the_changes_jobs_script_finds_only_skills_in_the_merge_commit_whatever_its_size` runs.
fn only_skills(files: &[String]) -> bool {
    let skill = |file: &String| file.starts_with(".proofkin/skills/");
    !files.is_empty() && files.iter().all(skill)
}

/// Whether a step of a summary job fails: a script that ends with `exit 1`, or one that checks
/// a result it has in a variable, as a gate or by itself, when that isn't success, or isn't
/// skipped where the script wants that.
fn step_fails(step: &Value, context: &Context) -> bool {
    let Some(script) = step["run"].as_str() else {
        return false;
    };
    if script.trim_end().ends_with("\nexit 1") && !script.contains("exit 0") {
        return true;
    }
    let env = step["env"].as_object().into_iter().flatten();
    env.into_iter().any(|(name, entry)| {
        let wants = |result: &str| script.contains(&format!("if [ \"${name}\" != {result} ]"));
        let result = value(entry, context);
        ((script.contains(&format!("=${name}\"")) || wants("success")) && result != "success")
            || (wants("skipped") && result != "skipped")
    })
}

/// How a job that runs ends, by its steps, with its outputs and the names of the steps it ran.
fn run_job(
    job: &Value,
    event: &Event,
    base: &Context,
) -> (String, BTreeMap<String, Value>, Vec<String>) {
    let mut context = Context {
        passed: true,
        failed: false,
        ..base.clone()
    };
    for (name, entry) in job["env"].as_object().into_iter().flatten() {
        let value = value(entry, &context);
        context.values.insert(format!("env.{name}"), value);
    }
    let mut ran = Vec::new();
    for step in job["steps"].as_array().into_iter().flatten() {
        let outcome = if !runs(&step["if"], &context) {
            "skipped"
        } else if step_fails(step, &context) {
            context.passed = false;
            context.failed = true;
            "failure"
        } else {
            "success"
        };
        if outcome != "skipped" {
            let name = step["name"].as_str().or(step["uses"].as_str());
            ran.extend(name.map(str::to_owned));
            context.checked_out |= text(&step["uses"]).starts_with("actions/checkout@");
        }
        let Some(id) = step["id"].as_str() else {
            continue;
        };
        let outcome_name = format!("steps.{id}.outcome");
        context.values.insert(outcome_name, outcome.into());
        if id == "skills" && context.checked_out && !event.no_outputs && only_skills(&event.files) {
            let only = "steps.skills.outputs.only".to_owned();
            context.values.insert(only, "true".into());
        }
        // `the_changes_jobs_script_finds_a_version_bump_in_the_whole_pull_request` runs it.
        if id == "bump" && context.checked_out && !event.no_outputs {
            let said = event.version_bump.map_or(Value::Null, Value::from);
            let name = "steps.bump.outputs.version_bump".to_owned();
            context.values.insert(name, said);
        }
        let filter = text(&step["uses"]).starts_with("dorny/paths-filter@");
        if filter && outcome == "success" && !event.no_outputs {
            for (name, value) in filter_outputs(step, &event.files) {
                context
                    .values
                    .insert(format!("steps.{id}.outputs.{name}"), value);
            }
        }
    }
    let outputs = job["outputs"].as_object().into_iter().flatten();
    let outputs = outputs
        .map(|(name, entry)| (name.clone(), value(entry, &context)))
        .collect();
    let result = if context.failed { "failure" } else { "success" };
    (result.to_owned(), outputs, ran)
}

/// The run of `workflow` that `event` starts.
pub fn run(workflow: &Value, event: &Event) -> Run {
    let option = |value: Option<&str>| value.map_or(Value::Null, Value::from);
    let mut values: HashMap<String, Value> = HashMap::from([
        ("github.event_name".to_owned(), event.name.into()),
        ("github.ref".to_owned(), event.git_ref.into()),
        ("github.base_ref".to_owned(), event.base.into()),
        (
            "github.event.repository.default_branch".to_owned(),
            "main".into(),
        ),
        ("github.run_attempt".to_owned(), "1".into()),
        ("github.event.action".to_owned(), option(event.action)),
        ("github.event.label.name".to_owned(), option(event.label)),
    ]);
    if event.name == "pull_request" {
        values.insert(
            "github.event.pull_request.labels.*.name".to_owned(),
            event.labels.clone().into(),
        );
    }
    let jobs = workflow["jobs"].as_object().expect("jobs");
    let mut run = Run {
        results: BTreeMap::new(),
        steps: BTreeMap::new(),
    };
    // Every job a job needs, itself or through another.
    let mut before: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    while run.results.len() < jobs.len() {
        let (name, job) = jobs
            .iter()
            .find(|(name, job)| {
                !run.results.contains_key(*name)
                    && needs(job).iter().all(|need| run.results.contains_key(need))
            })
            .expect("jobs whose needs end, each a job of the workflow");
        let needs = needs(job);
        let mut all: BTreeSet<String> = needs.iter().cloned().collect();
        for need in &needs {
            all.extend(before[need].iter().cloned());
        }
        let ended = |result: &str| all.iter().any(|job| run.results[job] == result);
        let mut context = Context {
            values: values.clone(),
            failed: ended("failure"),
            passed: all.iter().all(|job| run.results[job] == "success"),
            checked_out: false,
        };
        // A job sees only the jobs it needs itself.
        context.values.retain(|name, _| {
            let read = name
                .strip_prefix("needs.")
                .and_then(|n| n.split('.').next());
            read.is_none_or(|job| needs.iter().any(|need| need == job))
        });
        let results = needs.iter().map(|need| run.results[need].as_str());
        let results: Vec<&str> = results.collect();
        context
            .values
            .insert("needs.*.result".to_owned(), results.into());

        let forced = event.ends.get(name.as_str()).copied();
        let mut result = "skipped".to_owned();
        if runs(&job["if"], &context) && forced != Some("skipped") {
            let (ended, outputs, steps) = run_job(job, event, &context);
            result = forced.map_or(ended, str::to_owned);
            // Also when it failed or was cancelled: the steps before may have set its outputs.
            for (output, value) in outputs {
                values.insert(format!("needs.{name}.outputs.{output}"), value);
            }
            run.steps.insert(name.clone(), steps);
        }
        values.insert(format!("needs.{name}.result"), result.as_str().into());
        run.results.insert(name.clone(), result);
        before.insert(name.clone(), all);
    }
    run
}
