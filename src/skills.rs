//! Skills: reusable instructions for agents (how to bootstrap a project, review
//! security, debug an incident, ...). A plan step names them with `skill=a,b` and
//! the boss puts their text in the step's prompt, so every peer gets the same
//! procedure whichever provider runs it. Built-in skills ship with proofkin
//! (`skills/*.md`); a profile's own skills (`<profile>/skills/<name>.md`) are added
//! to them and replace built-ins of the same name. Enabled plugins add theirs
//! (`SKILL.md`): by name when no other skill has it, always as `<plugin>.<skill>`.
//! A repository's own skills (`.proofkin/skills/<name>.md`, versioned with its code) go
//! with every model task in its folder, on the worker that runs it, and replace the
//! requester's skill of the same name unless that is a profile skill whose front matter
//! says `overrides: repository` (see [`crate::repository_skills`] and `docs/skills.md`).
//! A step in a linked repository's folder may name one that no other skill has: the boss
//! finds it in the repository's clone and sends the name alone ([`Skills::sections_in`]).
//!
//! A skill is Markdown with front matter:
//!
//! ```text
//! ---
//! name: security-review
//! description: Security review of a change against common vulnerability classes
//! ---
//! # Security review
//! ...
//! ```
//!
//! Front matter reads as YAML reads it ([`front_matter`]): a description on one line,
//! continued on lines indented under it, a folded (`>`) or literal (`|`) block, or in quotes.
//! Saving a skill or an agent refuses front matter YAML can't read, saying where and what to
//! do ([`FrontMatterError`]); a skill saved with it before still reads, as far as it can.
//!
//! A profile's own skills have a sharing scope (see [`crate::knowledge::scope`]): a step's
//! `skill=` puts one in the prompt of the peer that runs the step only within it, and a private
//! one never ([`Skills::step_sections`]). Built-in, plugin and repository skills go wherever a
//! step names them.
//!
//! An agent is a role a plan step can take (`agent=name`): Markdown instructions with
//! front matter naming the skills it follows and the MCP servers it uses, the layout
//! of GitHub Copilot and Claude Code agents (`tools` and `model` are left out: what a
//! step may do is set by the folder's owner, and the peer picks its model):
//!
//! ```text
//! ---
//! name: security-reviewer
//! description: Reviews a change for security problems
//! skills: [security-review, code-review]
//! mcp-servers: [semgrep]
//! ---
//! You review changes the way a security engineer would...
//! ```
//!
//! A profile's own agents live in `<profile>/agents/<name>.md`; enabled plugins add
//! theirs (`agents/*.md`), by name when no other agent has it, always as
//! `<plugin>.<agent>`. A plugin agent's skills are its plugin's skills first.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::knowledge::scope::{self, Kind, Part, Scope, ScopeStore, Sharing, Span};
use crate::profile::validate_name;

/// The longest skill read from a file (it goes into prompts).
pub(crate) const MAX_SKILL_BYTES: u64 = 64 * 1024;

const BUILT_IN: &[(&str, &str)] = &[
    (
        "bootstrap-project",
        include_str!("../skills/bootstrap-project.md"),
    ),
    (
        "reverse-engineer",
        include_str!("../skills/reverse-engineer.md"),
    ),
    (
        "build-run-discovery",
        include_str!("../skills/build-run-discovery.md"),
    ),
    ("risk-review", include_str!("../skills/risk-review.md")),
    ("design-doc", include_str!("../skills/design-doc.md")),
    (
        "implement-change",
        include_str!("../skills/implement-change.md"),
    ),
    ("code-review", include_str!("../skills/code-review.md")),
    (
        "security-review",
        include_str!("../skills/security-review.md"),
    ),
    (
        "privacy-review",
        include_str!("../skills/privacy-review.md"),
    ),
    (
        "compliance-check",
        include_str!("../skills/compliance-check.md"),
    ),
    ("ops-insights", include_str!("../skills/ops-insights.md")),
    ("tsg-writing", include_str!("../skills/tsg-writing.md")),
    (
        "incident-debugging",
        include_str!("../skills/incident-debugging.md"),
    ),
    ("write-spec", include_str!("../skills/write-spec.md")),
    (
        "agent-blueprint",
        include_str!("../skills/agent-blueprint.md"),
    ),
    ("agent-evals", include_str!("../skills/agent-evals.md")),
    ("api-contract", include_str!("../skills/api-contract.md")),
    ("prototype-ux", include_str!("../skills/prototype-ux.md")),
    (
        "spec-to-claims",
        include_str!("../skills/spec-to-claims.md"),
    ),
    (
        "architecture-design",
        include_str!("../skills/architecture-design.md"),
    ),
    ("adr", include_str!("../skills/adr.md")),
    ("data-design", include_str!("../skills/data-design.md")),
    (
        "threat-modeling",
        include_str!("../skills/threat-modeling.md"),
    ),
    ("test-strategy", include_str!("../skills/test-strategy.md")),
    (
        "operability-design",
        include_str!("../skills/operability-design.md"),
    ),
    (
        "review-technical",
        include_str!("../skills/review-technical.md"),
    ),
    (
        "review-product",
        include_str!("../skills/review-product.md"),
    ),
    (
        "review-leadership",
        include_str!("../skills/review-leadership.md"),
    ),
    (
        "review-customer",
        include_str!("../skills/review-customer.md"),
    ),
    (
        "stakeholder-simulation",
        include_str!("../skills/stakeholder-simulation.md"),
    ),
    (
        "feedback-synthesis",
        include_str!("../skills/feedback-synthesis.md"),
    ),
    ("release-notes", include_str!("../skills/release-notes.md")),
    ("release-batch", include_str!("../skills/release-batch.md")),
    ("diagnose", include_str!("../skills/diagnose.md")),
    ("split-move", include_str!("../skills/split-move.md")),
    ("e2e", include_str!("../skills/e2e.md")),
    ("perf", include_str!("../skills/perf.md")),
    (
        "production-readiness",
        include_str!("../skills/production-readiness.md"),
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    /// `built-in`, `profile` or `plugin`.
    pub source: &'static str,
    /// The plugin it comes from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// For one of the profile's own skills saved with front matter YAML can't read, where and
    /// what to do (see [`FrontMatterError`]): its description is what can be read of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub front_matter_error: Option<String>,
}

/// A skill as a step's prompt carries it (`### Skill: <name>` and its text), so the worker
/// finds it there: a skill of the same name in the folder's repository takes its place,
/// unless its owner says it overrides the repository's (see [`crate::repository_skills`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSection {
    pub name: String,
    /// Its text's length in bytes, after its `### Skill: <name>` line.
    pub len: usize,
    /// Its text's SHA-256.
    pub sha256: String,
    /// It is a profile skill whose front matter says `overrides: repository`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overrides_repository: bool,
}

/// Whether a skill's front matter says it overrides a repository's skill of its name
/// (`overrides: repository`).
fn overrides_repository(text: &str) -> bool {
    front_matter(text)
        .0
        .get("overrides")
        .is_some_and(|v| v.iter().any(|v| v.eq_ignore_ascii_case("repository")))
}

/// A skill of an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSkillRef {
    pub plugin: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// The skills [`Skills::step_sections`] puts in a plan step's prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepSkills {
    /// Their sections, as [`Skills::sections_in`] gives them but for the private profile
    /// skills.
    pub text: String,
    /// Where each skill in `text` is, for the worker.
    pub sections: Vec<SkillSection>,
    /// Each profile skill named, with its scope and where its section is in `text`: none for
    /// a private one, which no step's prompt has.
    pub parts: Vec<Part>,
}

/// Reads a skill to import: a `SKILL.md`, a folder with one, or a Markdown file.
/// Returns its name (from its front matter, else its folder or file name) and text.
pub fn read_skill_file(path: &Path) -> Result<(String, String)> {
    let file = if path.is_dir() {
        path.join("SKILL.md")
    } else {
        path.to_path_buf()
    };
    let meta = std::fs::metadata(&file).with_context(|| {
        format!(
            "{} has no SKILL.md or isn't a Markdown file",
            path.display()
        )
    })?;
    if meta.len() > MAX_SKILL_BYTES {
        bail!(
            "{} is over 64 KB; skills go into prompts, keep them short",
            file.display()
        );
    }
    let text =
        std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let text = text.trim_start_matches('\u{feff}').to_owned();
    let fallback = if file.file_name().is_some_and(|n| n == "SKILL.md") {
        file.parent().and_then(|p| p.file_name())
    } else {
        file.file_stem()
    }
    .and_then(|n| n.to_str())
    .unwrap_or_default()
    .to_owned();
    let name = front_matter_name(&text).unwrap_or(fallback);
    validate_name(&name)
        .with_context(|| format!("the skill's name {name:?} isn't usable; rename it"))?;
    Ok((name, text))
}

/// The `name:` in a skill's front matter, if it has one.
pub fn front_matter_name(text: &str) -> Option<String> {
    front_matter(text)
        .0
        .get("name")
        .and_then(|name| name.first())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// Splits front matter from the body; returns (description, body). The description is read
/// as YAML reads it (see [`front_matter`]).
pub(crate) fn parse(text: &str) -> (String, &str) {
    let read = read_front_matter(text);
    let description = read
        .fields
        .get("description")
        .and_then(|values| values.first())
        .cloned()
        .unwrap_or_default();
    (description, read.body)
}

/// Front matter as `key -> values`, and the body after it, read as YAML reads it: a value on
/// its key's line, continued on lines indented under it, a folded (`>`) or literal (`|`)
/// block, or a value in quotes. A list key's value is a list (`[a, b]`, `a, b` or `- item`
/// lines), or a map whose keys are the values (`mcp-servers:` with a server per key). Of front
/// matter YAML can't read, it gives what can be read (see [`front_matter_error`]).
pub fn front_matter(text: &str) -> (BTreeMap<String, Vec<String>>, &str) {
    let read = read_front_matter(text);
    (read.fields, read.body)
}

/// What YAML can't read in `text`'s front matter, if anything: saving a skill or an agent
/// refuses it ([`Skills::add`], [`Skills::add_agent`]).
pub fn front_matter_error(text: &str) -> Option<FrontMatterError> {
    read_front_matter(text).error
}

/// Something in front matter that YAML can't read: the key it is in, the first line at fault,
/// counted from the file's first line, and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatterError {
    pub key: String,
    pub line: usize,
    pub fix: String,
}

impl std::fmt::Display for FrontMatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}, line {}: {}", self.key, self.line, self.fix)
    }
}

impl std::error::Error for FrontMatterError {}

/// The keys whose value is one value, not a list.
const ONE_VALUE: &[&str] = &["name", "description", "model"];

/// What to do with an indentation of tabs.
const TABS: &str = "indent with spaces, not tabs";

/// How many maps and lists deep [`Reader`] reads: front matter needs a few levels, and what is
/// deeper is skipped, unread, so no file nests the reader out of stack.
const MAX_DEPTH: usize = 32;

/// Front matter as [`read_front_matter`] reads it.
struct FrontMatter<'a> {
    fields: BTreeMap<String, Vec<String>>,
    body: &'a str,
    /// The first thing in it YAML can't read.
    error: Option<FrontMatterError>,
}

/// Reads `text`'s front matter (see [`front_matter`]): the one reader of skills' and agents'
/// front matter, for their lists, the prompts and saving.
fn read_front_matter(text: &str) -> FrontMatter<'_> {
    let text = text.trim_start_matches('\u{feff}');
    let mut read = FrontMatter {
        fields: BTreeMap::new(),
        body: text,
        error: None,
    };
    let Some(rest) = text.strip_prefix("---") else {
        return read;
    };
    let Some((head, after)) = rest.split_once("\n---") else {
        read.error = never_closed(rest);
        return read;
    };
    // The body starts on the line after the closing `---`.
    read.body = after
        .split_once('\n')
        .map_or("", |(_, rest)| rest)
        .trim_start_matches(['\r', '\n']);
    // The head starts with the rest of the opening line, line 1.
    let lines = head
        .split('\n')
        .enumerate()
        .skip(1)
        .map(|(i, text)| Line {
            no: i + 1,
            text: text.strip_suffix('\r').unwrap_or(text),
        })
        .collect();
    let mut reader = Reader {
        lines,
        at: 0,
        depth: 0,
        anchors: BTreeMap::new(),
        room: head.len(),
        error: None,
    };
    for (key, value) in reader.document() {
        let values = match value {
            Value::Null => Vec::new(),
            Value::Scalar(value) if ONE_VALUE.contains(&key.as_str()) => vec![value],
            Value::Scalar(value) => value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect(),
            Value::Items(items) => items,
        };
        read.fields.insert(key, values);
    }
    read.error = reader.error;
    read
}

/// Front matter that never ends: a `---` line and a key under it, but no `---` line after.
fn never_closed(rest: &str) -> Option<FrontMatterError> {
    let mut lines = rest.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    let (opening, first) = (lines.next()?, lines.next()?);
    let keyed = !first.starts_with([' ', '\t']) && key_of(first).is_some();
    (opening.trim().is_empty() && keyed).then(|| FrontMatterError {
        key: "front matter".into(),
        line: 1,
        fix: "end the front matter with a line of ---".into(),
    })
}

/// A line of front matter: its number in the file, and its text without its line end.
#[derive(Clone, Copy)]
struct Line<'a> {
    no: usize,
    text: &'a str,
}

impl<'a> Line<'a> {
    /// What follows its indentation.
    fn content(self) -> &'a str {
        self.text.trim_start_matches([' ', '\t'])
    }

    /// Its indentation, tabs included (YAML takes spaces only: see [`Line::spaces`]).
    fn indent(self) -> usize {
        self.text.len() - self.content().len()
    }

    /// The spaces it starts with.
    fn spaces(self) -> usize {
        self.text.len() - self.text.trim_start_matches(' ').len()
    }

    /// It is blank, or a comment.
    fn skipped(self) -> bool {
        self.content().is_empty() || self.content().starts_with('#')
    }
}

/// A value in front matter: none, a scalar, or a list's items (a map's keys).
#[derive(Clone)]
enum Value {
    Null,
    Scalar(String),
    Items(Vec<String>),
}

impl Value {
    /// How many bytes of text it holds.
    fn size(&self) -> usize {
        match self {
            Value::Null => 0,
            Value::Scalar(text) => text.len(),
            Value::Items(items) => items.iter().map(String::len).sum(),
        }
    }
}

/// Where a value is: under a key of a map whose keys are at `indent`, or in an item of a list
/// whose dashes are (`item`).
#[derive(Clone, Copy)]
struct At {
    indent: usize,
    item: bool,
}

impl At {
    /// Whether `line` comes after the value: it is less indented than the value's key (or
    /// dash), or as indented and starts the map's next key (or the list's next item).
    fn ends(self, line: Line) -> bool {
        let content = line.content();
        line.indent() < self.indent
            || line.indent() == self.indent
                && (key_of(content).is_some()
                    || spaceless_key(content).is_some()
                    || explicit(content)
                    || self.item && is_item(content))
    }
}

/// Reads front matter's lines as YAML does: the keys at its top, each with its value. It keeps
/// the first thing YAML can't read, by line, and reads what it can of it.
struct Reader<'a> {
    lines: Vec<Line<'a>>,
    /// The next line to read.
    at: usize,
    /// How many maps and lists it is in.
    depth: usize,
    /// The values of the anchors (`&name`) read so far, which aliases (`*name`) repeat.
    anchors: BTreeMap<String, Value>,
    /// How many more bytes aliases may repeat: as many as the front matter has, so no file
    /// makes the reader copy much more than it reads.
    room: usize,
    error: Option<FrontMatterError>,
}

impl<'a> Reader<'a> {
    /// Keeps what YAML can't read on `line`, in `key`, unless it keeps something before it.
    fn fail(&mut self, key: &str, line: usize, fix: impl Into<String>) {
        if self.error.as_ref().is_some_and(|e| e.line <= line) {
            return;
        }
        self.error = Some(FrontMatterError {
            key: key.to_owned(),
            line,
            fix: fix.into(),
        });
    }

    /// The next line that is neither blank nor a comment, which it moves to.
    fn next_line(&mut self) -> Option<Line<'a>> {
        while let Some(&line) = self.lines.get(self.at) {
            if !line.skipped() {
                return Some(line);
            }
            self.at += 1;
        }
        None
    }

    /// Skips the lines indented past `indent`, unread.
    fn skip_under(&mut self, indent: usize) {
        self.skip_while(|line| line.indent() > indent);
    }

    /// Skips the lines that `holds`, unread, up to the first that doesn't.
    fn skip_while(&mut self, holds: impl Fn(Line) -> bool) {
        while let Some(line) = self.next_line() {
            if !holds(line) {
                break;
            }
            self.at += 1;
        }
    }

    /// Whether a map or a list, whose lines are those that `holds`, is nested past
    /// [`MAX_DEPTH`]: then its lines are skipped, unread. Else it is read a level deeper.
    fn too_deep(&mut self, holds: impl Fn(Line) -> bool) -> bool {
        if self.depth < MAX_DEPTH {
            self.depth += 1;
            return false;
        }
        self.skip_while(holds);
        true
    }

    /// The front matter's keys and values: a map at its first line's indentation. Front
    /// matter that isn't such a map (a list, a flow collection, or text) has none.
    fn document(&mut self) -> Vec<(String, Value)> {
        let Some(first) = self.next_line() else {
            return Vec::new();
        };
        if first.content().starts_with(['{', '[']) {
            return Vec::new();
        }
        let indent = first.indent();
        let keyed =
            |l: &Line| !l.skipped() && l.indent() == indent && key_of(l.content()).is_some();
        if !self.lines.iter().any(keyed) {
            return Vec::new();
        }
        let entries = self.map("front matter", indent, None);
        if let Some(line) = self.next_line() {
            let last = entries
                .last()
                .map_or("front matter", |(key, _)| key.as_str());
            let last = last.to_owned();
            self.fail(&last, line.no, "indent it as much as the keys above it");
        }
        entries
    }

    /// A map whose keys are at `indent`, the value of `owner`: its keys and their values.
    /// `first` is its first key and the rest of its line, when it starts on a list item's.
    fn map(
        &mut self,
        owner: &str,
        indent: usize,
        first: Option<(String, &'a str, usize)>,
    ) -> Vec<(String, Value)> {
        let at = At {
            indent,
            item: false,
        };
        let mut entries: Vec<(String, Value)> = Vec::new();
        if self.too_deep(|line| line.indent() >= indent) {
            return entries;
        }
        if let Some((key, rest, no)) = first {
            let value = self.value(&key, at, rest, no);
            entries.push((key, value));
        }
        while let Some(line) = self.next_line() {
            if line.indent() < indent {
                break;
            }
            self.at += 1;
            let last = entries
                .last()
                .map_or(owner, |(key, _)| key.as_str())
                .to_owned();
            let own = key_of(line.content());
            let tabbed = line.spaces() < line.indent();
            if line.indent() > indent {
                match (&own, tabbed) {
                    // A key indented with tabs: read as one of this map's.
                    (Some((key, _)), true) => self.fail(key, line.no, TABS),
                    (None, true) => {
                        self.fail(&last, line.no, TABS);
                        continue;
                    }
                    (_, false) => {
                        let fix = format!(
                            "this line belongs to no key: make it a key: value line, or part of \
                             the {last}"
                        );
                        self.fail(&last, line.no, fix);
                        continue;
                    }
                }
            }
            let Some((key, rest)) = own else {
                if explicit(line.content()) {
                    // A key YAML marks with `?`, or the value after it: not read into.
                    self.skip_under(indent);
                    continue;
                }
                match spaceless_key(line.content()) {
                    Some(word) => self.fail(word, line.no, "put a space after the colon"),
                    None => self.fail(
                        &last,
                        line.no,
                        "write it as key: value, or indent it under the key it belongs to",
                    ),
                }
                continue;
            };
            if tabbed {
                self.fail(&key, line.no, TABS);
            }
            if entries.iter().any(|(k, _)| *k == key) {
                self.fail(&key, line.no, format!("the {key} is given twice: keep one"));
            }
            let value = self.value(&key, at, rest, line.no);
            entries.push((key, value));
        }
        self.depth -= 1;
        entries
    }

    /// A list whose dashes are at `indent`, the value of `key`: its items, each a scalar's
    /// value, else the text after its dash.
    fn list(&mut self, key: &str, indent: usize) -> Vec<String> {
        let at = At { indent, item: true };
        let mut items = Vec::new();
        let held = |line: Line| {
            line.indent() > indent || line.indent() == indent && is_item(line.content())
        };
        if self.too_deep(held) {
            return items;
        }
        while let Some(line) = self.next_line() {
            let content = line.content();
            if !held(line) {
                break;
            }
            self.at += 1;
            let tabbed = line.spaces() < line.indent();
            if line.indent() > indent {
                let fix = if tabbed {
                    TABS.to_owned()
                } else {
                    format!(
                        "this line belongs to no item of the {key}: start it with \"- \", or \
                         indent it under the item it continues"
                    )
                };
                self.fail(key, line.no, fix);
                continue;
            }
            if tabbed {
                self.fail(key, line.no, TABS);
            }
            let after = properties_off(&content[1..]);
            if is_item(after) || after == "?" || after.starts_with("? ") {
                // A list in the item, or a key YAML marks with `?`: not read into.
                self.skip_under(indent);
                items.push(after.trim_end().to_owned());
                continue;
            }
            if let Some((first, rest)) = key_of(after) {
                // A map in the item: its first key on the dash's line, its others under it.
                let column = line.text.len() - after.len();
                self.map(key, column, Some((first, rest, line.no)));
                items.push(after.trim_end().to_owned());
                continue;
            }
            match self.value(key, at, &content[1..], line.no) {
                Value::Scalar(value) if !value.trim().is_empty() => {
                    items.push(value.trim().to_owned())
                }
                Value::Items(_) if !after.is_empty() && !after.starts_with('#') => {
                    items.push(after.trim_end().to_owned())
                }
                _ => {}
            }
        }
        self.depth -= 1;
        items
    }

    /// The value of `key` (at `at`), whose colon (or dash) is on line `no`: `rest`, the rest of
    /// that line, else what the lines under it hold. An anchor before it (`&name`) keeps it for
    /// the aliases after it (`*name`).
    fn value(&mut self, key: &str, at: At, rest: &'a str, no: usize) -> Value {
        let (anchor, rest) = properties(rest);
        let value = if !rest.is_empty() && !rest.starts_with('#') {
            self.inline(key, at, rest, no)
        } else {
            self.under(key, at)
        };
        self.anchor(anchor, value)
    }

    /// `value`, kept as anchor `name`'s, if it has one.
    fn anchor(&mut self, name: Option<&str>, value: Value) -> Value {
        if let Some(name) = name {
            self.anchors.insert(name.to_owned(), value.clone());
        }
        value
    }

    /// The value of `key` (at `at`) that the lines under its key hold.
    fn under(&mut self, key: &str, at: At) -> Value {
        let Some(line) = self.next_line() else {
            return Value::Null;
        };
        let (indent, content) = (line.indent(), line.content());
        // A map's list may sit at its key's own indentation (`skills:`, then `- a`).
        if is_item(content) && (indent > at.indent || indent == at.indent && !at.item) {
            return Value::Items(self.list(key, indent));
        }
        if indent <= at.indent {
            if at.ends(line) {
                return Value::Null;
            }
            // Its value, but not indented under its key.
            self.fail(key, line.no, continue_fix(key));
        } else if line.spaces() <= at.indent {
            self.fail(key, line.no, TABS);
        }
        if indent > at.indent && explicit(content) {
            // A map whose first entry YAML marks out (`? key`).
            let keys = self.map(key, indent, None);
            return Value::Items(keys.into_iter().map(|(key, _)| key).collect());
        }
        self.at += 1;
        match key_of(content) {
            Some((first, rest)) if indent > at.indent => {
                let keys = self.map(key, indent, Some((first, rest, line.no)));
                Value::Items(keys.into_iter().map(|(key, _)| key).collect())
            }
            _ => {
                let (anchor, text) = properties(content);
                let value = self.inline(key, at, text, line.no);
                self.anchor(anchor, value)
            }
        }
    }

    /// A value that starts with `text`, on line `no`.
    fn inline(&mut self, key: &str, at: At, text: &'a str, no: usize) -> Value {
        let Some(&first) = text.as_bytes().first() else {
            return Value::Null;
        };
        match first {
            b'"' | b'\'' => self.quoted(key, at, text, no),
            b'[' | b'{' => self.flow(key, at, text, no),
            b'|' | b'>' => self.block(key, at, text, no),
            b'*' => self.alias(key, at, text, no),
            _ => {
                let reserved = matches!(first, b'@' | b'`' | b'%' | b',' | b']' | b'}')
                    || is_item(text)
                    || text.starts_with("? ")
                    || text.starts_with(": ");
                if reserved {
                    let first = char::from(first);
                    let fix = format!(
                        "put the {key} in quotes: a value can't start with {first} without them"
                    );
                    self.fail(key, no, fix);
                }
                self.plain(key, at, text, no)
            }
        }
    }

    /// An alias (`*name`) from `text`, on line `no`: the value of the anchor before it that
    /// names it (`&name`). YAML can't read an alias with no such anchor, nor more after it on
    /// its line: a value that starts with `*` needs quotes. Past [`Reader::room`], an alias
    /// reads as its own text.
    fn alias(&mut self, key: &str, at: At, text: &'a str, no: usize) -> Value {
        let end = text[1..]
            .find([' ', '\t', ',', '[', ']', '{', '}'])
            .map_or(text.len(), |i| i + 1);
        if ends_line(&text[end..])
            && let Some(value) = self.anchors.get(&text[1..end])
        {
            if value.size() > self.room {
                return Value::Scalar(text[..end].to_owned());
            }
            self.room -= value.size();
            return value.clone();
        }
        let fix = format!("put the {key} in quotes: a value can't start with * without them");
        self.fail(key, no, fix);
        self.plain(key, at, text, no)
    }

    /// A value without quotes from `first` (on line `no`), with the lines that continue it,
    /// folded as YAML folds them: each line break a space, each empty line a line break.
    fn plain(&mut self, key: &str, at: At, first: &str, no: usize) -> Value {
        let (mut value, mut ended) = self.plain_part(key, first, no);
        let mut empty = 0;
        while let Some(&line) = self.lines.get(self.at) {
            let content = line.content();
            if content.is_empty() {
                empty += 1;
                self.at += 1;
                continue;
            }
            // Nothing continues it after a comment.
            if ended || content.starts_with('#') {
                break;
            }
            if line.indent() <= at.indent {
                if at.ends(line) {
                    break;
                }
                self.fail(key, line.no, continue_fix(key));
            } else if line.spaces() <= at.indent {
                // A key indented with tabs is the map's (which says so), not more of the value.
                if key_of(content).is_some() {
                    break;
                }
                self.fail(key, line.no, TABS);
            }
            let (part, comment) = self.plain_part(key, content, line.no);
            fold(&mut value, empty, &part);
            (empty, ended) = (0, comment);
            self.at += 1;
        }
        Value::Scalar(value)
    }

    /// The part on one line (`text`, line `no`) of a value without quotes: up to a comment,
    /// trimmed, and whether a comment ends it. YAML reads a colon followed by a space, or
    /// ending the line, as a key's.
    fn plain_part(&mut self, key: &str, text: &str, no: usize) -> (String, bool) {
        let comment = comment_at(text);
        let part = text[..comment.unwrap_or(text.len())].trim_matches([' ', '\t']);
        if part.contains(": ") || part.contains(":\t") {
            let fix =
                format!("put the {key} in quotes: a value without them can't have \": \" in it");
            self.fail(key, no, fix);
        } else if part.ends_with(':') {
            let fix = format!(
                "put the {key} in quotes: a value without them can't end a line with \":\""
            );
            self.fail(key, no, fix);
        }
        (part.to_owned(), comment.is_some())
    }

    /// A value in quotes from `first` (on line `no`), over as many lines as it takes.
    fn quoted(&mut self, key: &str, at: At, first: &'a str, no: usize) -> Value {
        let quote = char::from(first.as_bytes()[0]);
        let mut raw = String::new();
        let mut text = &first[1..];
        let mut lines: Vec<Line<'a>> = Vec::new();
        let rest = loop {
            if let Some(end) = closing(text, quote) {
                raw.push_str(&text[..end]);
                break &text[end + 1..];
            }
            raw.push_str(text);
            let Some(&line) = self.lines.get(self.at + lines.len()) else {
                self.fail(key, no, format!("close the {quote} that starts the {key}"));
                // What can be read: the rest of its line.
                return Value::Scalar(first[1..].trim().to_owned());
            };
            raw.push('\n');
            lines.push(line);
            text = line.text;
        };
        self.at += lines.len();
        for &line in &lines {
            self.continues(key, at, line);
        }
        let inside = format!("put all of the {key} inside its quotes");
        if !ends_line(rest) {
            self.fail(key, lines.last().map_or(no, |line| line.no), inside.clone());
        }
        let value = match unquote(&raw, quote == '"') {
            Ok(value) => value,
            Err((line, escape)) => {
                let fix = format!(
                    "{escape} isn't an escape YAML reads: write \\\\ for a backslash in double \
                     quotes, or use single quotes"
                );
                self.fail(key, no + line, fix);
                raw
            }
        };
        self.trailing(key, at, &inside);
        Value::Scalar(value)
    }

    /// A flow collection (`[a, b]`, `{a: 1}`) from `first` (on line `no`), over as many lines
    /// as it takes: a list's items, or a map's keys.
    fn flow(&mut self, key: &str, at: At, first: &'a str, no: usize) -> Value {
        let (open, close) = if first.starts_with('[') {
            ('[', ']')
        } else {
            ('{', '}')
        };
        let mut text = first.to_owned();
        let mut lines: Vec<Line<'a>> = Vec::new();
        let (end, items) = loop {
            if let Some(read) = read_flow(&text) {
                break read;
            }
            let Some(&line) = self.lines.get(self.at + lines.len()) else {
                let fix = format!("close the {open} that starts the {key} with {close}");
                self.fail(key, no, fix);
                return self.plain(key, at, first, no);
            };
            text.push('\n');
            text.push_str(line.text);
            lines.push(line);
        };
        if !ends_line(&text[end + 1..]) {
            let fix = format!(
                "put the {key} in quotes: a value that starts with {open} ends at its {close}"
            );
            self.fail(key, lines.last().map_or(no, |line| line.no), fix);
            if lines.is_empty() {
                // What can be read: its line, as text.
                return self.plain(key, at, first, no);
            }
        }
        self.at += lines.len();
        // YAML takes the closing bracket on a line of its own at its key's indentation.
        for &line in lines
            .iter()
            .filter(|line| !line.content().starts_with(close))
        {
            self.continues(key, at, line);
        }
        self.trailing(
            key,
            at,
            &format!("put all of the {key} inside its {open} {close}"),
        );
        Value::Items(items)
    }

    /// A block value from its header on line `no` (`|` literal or `>` folded, with `-` or `+`
    /// and an indentation digit): the lines under it indented past its key, as much as the
    /// digit says, else as its first line.
    fn block(&mut self, key: &str, at: At, header: &'a str, no: usize) -> Value {
        let folded = header.starts_with('>');
        let (mut chomp, mut digit) = (None, None);
        let mut rest = &header[1..];
        loop {
            match rest.chars().next() {
                Some(c @ ('-' | '+')) if chomp.is_none() => chomp = Some(c),
                Some(c @ '1'..='9') if digit.is_none() => digit = c.to_digit(10),
                _ => break,
            }
            rest = &rest[1..];
        }
        if !ends_line(rest) {
            let fix = format!(
                "start the {key}'s block with | or > alone on its line, or with - or + and a \
                 digit after it"
            );
            self.fail(key, no, fix);
            return self.plain(key, at, header, no);
        }
        let mut indent = digit.map(|digit| at.indent + digit as usize);
        let mut lines: Vec<&'a str> = Vec::new();
        // The empty line with the most spaces before its first line of text, if any.
        let mut widest: Option<Line> = None;
        while let Some(&line) = self.lines.get(self.at) {
            if line.content().is_empty() {
                // Empty lines are part of it, up to its end; spaces past its indentation are
                // text, as YAML reads them.
                match indent {
                    Some(want) if line.spaces() >= want => lines.push(&line.text[want..]),
                    Some(_) => lines.push(""),
                    None => {
                        if widest.is_none_or(|w| line.spaces() > w.spaces()) {
                            widest = Some(line);
                        }
                        lines.push("");
                    }
                }
                self.at += 1;
                continue;
            }
            let want = match indent {
                Some(want) => want,
                None if line.spaces() > at.indent => {
                    let want = *indent.insert(line.spaces());
                    if let Some(empty) = widest.filter(|w| w.spaces() > want) {
                        let fix = format!(
                            "remove the spaces on this empty line: it can't have more than the \
                             first line of the {key}"
                        );
                        self.fail(key, empty.no, fix);
                    }
                    want
                }
                None => at.indent + 1,
            };
            if line.spaces() >= want {
                lines.push(&line.text[want..]);
                self.at += 1;
                continue;
            }
            if line.skipped() || at.ends(line) {
                break;
            }
            // Less indented than the block, yet not what comes after it.
            let fix = if line.indent() >= want {
                TABS.to_owned()
            } else if line.indent() > at.indent {
                format!("indent each line of the {key} as much as its first line")
            } else {
                continue_fix(key)
            };
            self.fail(key, line.no, fix);
            lines.push(line.content());
            self.at += 1;
        }
        let end = lines
            .iter()
            .rposition(|line| !line.is_empty())
            .map_or(0, |i| i + 1);
        let mut value = if folded {
            fold_block(&lines[..end])
        } else {
            lines[..end].join("\n")
        };
        if end > 0 && chomp != Some('-') {
            value.push('\n');
        }
        if chomp == Some('+') {
            value.push_str(&"\n".repeat(lines.len() - end));
        }
        Value::Scalar(value)
    }

    /// Checks `line`, which continues a value in quotes or brackets: YAML wants it indented
    /// past the value's key (or dash), with spaces.
    fn continues(&mut self, key: &str, at: At, line: Line) {
        if line.content().is_empty() || line.spaces() > at.indent {
            return;
        }
        let fix = if line.indent() > at.indent {
            TABS.to_owned()
        } else {
            continue_fix(key)
        };
        self.fail(key, line.no, fix);
    }

    /// The lines after a value that ended on its last line (in quotes or brackets), up to what
    /// comes after it: one that isn't blank or a comment is more of it, which YAML can't read
    /// (`fix` says what to do).
    fn trailing(&mut self, key: &str, at: At, fix: &str) {
        while let Some(line) = self.next_line() {
            if at.ends(line) {
                break;
            }
            self.fail(key, line.no, fix);
            self.at += 1;
        }
    }
}

/// What to do with a line that continues `key`'s value but isn't indented under its key.
fn continue_fix(key: &str) -> String {
    format!("indent a continuation line, or put the {key} on one line")
}

/// The key a line's text (after its indentation) starts with, unquoted, and the rest of the
/// line after its colon; none for a line that isn't `key:`, then a space or the line's end.
fn key_of(text: &str) -> Option<(String, &str)> {
    if text.starts_with('#') || is_item(text) || text == "?" || text.starts_with("? ") {
        return None;
    }
    if let Some(quote) = text.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let end = 1 + closing(&text[1..], quote)?;
        let rest = text[end + 1..]
            .trim_start_matches([' ', '\t'])
            .strip_prefix(':')?;
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return None;
        }
        let key = unquote(&text[1..end], quote == '"').ok()?;
        return Some((key, rest));
    }
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && i > 0 && matches!(bytes[i - 1], b' ' | b'\t') {
            return None;
        }
        if b == b':' && matches!(bytes.get(i + 1), None | Some(b' ' | b'\t')) {
            let key = text[..i].trim_end_matches([' ', '\t']);
            return (!key.is_empty()).then(|| (key.to_owned(), &text[i + 1..]));
        }
    }
    None
}

/// The word of a line that would be `word: value` but for the space after its colon
/// (`name:value`).
fn spaceless_key(text: &str) -> Option<&str> {
    let (word, value) = text.split_once(':')?;
    let named = word.starts_with(|c: char| c.is_ascii_alphabetic())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    let joined = !value.is_empty() && !value.starts_with([' ', '\t', '/', ':']);
    (named && joined).then_some(word)
}

/// Whether a line's text (after its indentation) is a list's item: `-`, then a space or
/// nothing.
fn is_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ") || text.starts_with("-\t")
}

/// Whether a line's text (after its indentation) starts a map's entry YAML marks out: a key
/// after `?`, or a value after `:` (of that key, or of an empty one).
fn explicit(text: &str) -> bool {
    ["?", ":"].iter().any(|mark| {
        text.strip_prefix(mark)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    })
}

/// `text` without the anchors (`&a`) and tags (`!!str`) a value may start with.
fn properties_off(text: &str) -> &str {
    properties(text).1
}

/// The anchor (`&a`) among the properties (anchors and tags such as `!!str`) a value's `text`
/// starts with, if any, and the text after them.
fn properties(text: &str) -> (Option<&str>, &str) {
    let mut text = text.trim_start_matches([' ', '\t']);
    let mut anchor = None;
    while text.starts_with(['&', '!']) {
        let end = text.find([' ', '\t']).unwrap_or(text.len());
        anchor = text[..end]
            .strip_prefix('&')
            .filter(|name| !name.is_empty())
            .or(anchor);
        text = text[end..].trim_start_matches([' ', '\t']);
    }
    (anchor, text)
}

/// Whether `rest`, what follows a value on its line, is nothing but white space and a comment.
fn ends_line(rest: &str) -> bool {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    trimmed.is_empty() || trimmed.starts_with('#') && trimmed.len() < rest.len()
}

/// Where a comment starts on a line of a value without quotes: at a `#` after a space or a tab.
fn comment_at(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    (0..bytes.len()).find(|&i| bytes[i] == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')))
}

/// Adds `part`, the next line of a value without quotes, to `value`: the line break before it
/// folds into a space, else each of the `empty` lines before it into a line break.
fn fold(value: &mut String, empty: usize, part: &str) {
    if empty == 0 {
        value.push(' ');
    } else {
        value.push_str(&"\n".repeat(empty));
    }
    value.push_str(part);
}

/// The lines of a folded block (`>`), their indentation off, folded as YAML folds them: a line
/// break between two lines of text is a space, and one beside a more indented line stays, as
/// each empty line's does.
fn fold_block(lines: &[&str]) -> String {
    let mut value = String::new();
    let mut empty = 0;
    // Whether the line before was text (not more indented), once there is one.
    let mut text_before: Option<bool> = None;
    for line in lines {
        if line.is_empty() {
            empty += 1;
            continue;
        }
        let text = !line.starts_with([' ', '\t']);
        let breaks = match text_before {
            None => empty,
            Some(true) if text && empty == 0 => {
                value.push(' ');
                0
            }
            Some(true) if text => empty,
            Some(_) => empty + 1,
        };
        value.push_str(&"\n".repeat(breaks));
        value.push_str(line);
        (text_before, empty) = (Some(text), 0);
    }
    value
}

/// Where the quote that closes a value in quotes `quote` is in `text`, the value's text after
/// its opening quote: for `"`, the first one no backslash escapes; for `'`, the first one not
/// doubled.
fn closing(text: &str, quote: char) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match (quote, bytes[i]) {
            ('"', b'\\') => i += 2,
            ('"', b'"') => return Some(i),
            ('\'', b'\'') if bytes.get(i + 1) == Some(&b'\'') => i += 2,
            ('\'', b'\'') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// The value of a scalar in quotes from `raw`, its text between its quotes (its lines joined
/// with `\n`): its line breaks folded as YAML folds them (white space around them goes, one is
/// a space, each empty line a line break), and its escapes read (`\"`, `\n`, `\x41`, an
/// escaped line break... in double quotes, `''` in single ones). An escape YAML doesn't read
/// fails, with its line (counted from the opening quote's) and its text.
fn unquote(raw: &str, double: bool) -> Result<String, (usize, String)> {
    let mut value = String::new();
    // Where what escapes wrote ends: folding a line break trims the white space after it only.
    let mut kept = 0;
    let mut line = 0;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                line += 1;
                let end = kept + value[kept..].trim_end_matches([' ', '\t']).len();
                value.truncate(end);
                let mut empty = 0;
                loop {
                    while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
                    if chars.next_if_eq(&'\n').is_none() {
                        break;
                    }
                    (empty, line) = (empty + 1, line + 1);
                }
                if empty == 0 {
                    value.push(' ');
                } else {
                    value.push_str(&"\n".repeat(empty));
                }
                kept = value.len();
            }
            '\'' if !double => {
                // `''`: one quote.
                chars.next();
                value.push('\'');
            }
            '\\' if double => {
                let escape = chars.next().unwrap_or('\\');
                let read = match escape {
                    '0' => '\0',
                    'a' => '\u{7}',
                    'b' => '\u{8}',
                    't' | '\t' => '\t',
                    'n' => '\n',
                    'v' => '\u{b}',
                    'f' => '\u{c}',
                    'r' => '\r',
                    'e' => '\u{1b}',
                    'N' => '\u{85}',
                    '_' => '\u{a0}',
                    'L' => '\u{2028}',
                    'P' => '\u{2029}',
                    ' ' | '"' | '/' | '\\' => escape,
                    'x' | 'u' | 'U' => {
                        let digits = match escape {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let hex: String = (0..digits)
                            .map_while(|_| chars.next_if(char::is_ascii_hexdigit))
                            .collect();
                        let code = u32::from_str_radix(&hex, 16).ok();
                        match code
                            .filter(|_| hex.len() == digits)
                            .and_then(char::from_u32)
                        {
                            Some(read) => read,
                            None => return Err((line, format!("\\{escape}{hex}"))),
                        }
                    }
                    '\n' => {
                        // An escaped line break: no space, and the next line's indentation goes.
                        line += 1;
                        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
                        kept = value.len();
                        continue;
                    }
                    other => return Err((line, format!("\\{other}"))),
                };
                value.push(read);
                kept = value.len();
            }
            c => value.push(c),
        }
    }
    Ok(value)
}

/// Reads the flow collection `text` starts with (`[` or `{`): where its closing bracket is,
/// and its items (a map's keys), unquoted, their line breaks spaces. None while it is open.
fn read_flow(text: &str) -> Option<(usize, Vec<String>)> {
    let map = text.starts_with('{');
    let (mut depth, mut items, mut item) = (0, Vec::new(), String::new());
    // The last character read that isn't white space, outside quotes and comments.
    let mut last = ' ';
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        match c {
            '"' | '\'' if matches!(last, '[' | '{' | ',' | ':') => {
                let end = i + 1 + closing(&text[i + 1..], c)?;
                item.push_str(&text[i..=end]);
                (i, last) = (end + 1, c);
                continue;
            }
            '#' if text[..i].ends_with([' ', '\t', '\n']) => {
                // A comment, to its line's end.
                i = text[i..].find('\n').map_or(text.len(), |n| i + n);
                continue;
            }
            '[' | '{' => {
                depth += 1;
                if depth > 1 {
                    item.push(c);
                }
            }
            ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    items.extend(flow_item(&item, map));
                    return Some((i, items));
                }
                item.push(c);
            }
            ',' if depth == 1 => {
                items.extend(flow_item(&item, map));
                item.clear();
            }
            _ => item.push(c),
        }
        if !c.is_whitespace() {
            last = c;
        }
        i += c.len_utf8();
    }
    None
}

/// An item of a flow collection as [`front_matter`] gives it, from its text: a list's item
/// unquoted, or a map's key; its line breaks spaces. None for an empty one.
fn flow_item(item: &str, map: bool) -> Option<String> {
    let item = item.trim();
    let quote = item.chars().next().filter(|c| matches!(c, '"' | '\''));
    let value = match quote {
        _ if map => key_of(item).map_or_else(|| one_line(item), |(key, _)| one_line(&key)),
        Some(quote) if item.len() > 1 && closing(&item[1..], quote) == Some(item.len() - 2) => {
            unquote(&item[1..item.len() - 1], quote == '"').ok()?
        }
        _ => one_line(item),
    };
    (!value.is_empty()).then_some(value)
}

/// `text` with each run of white space one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A role a plan step can take: its instructions, the skills it follows and the MCP
/// servers it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentDef {
    pub name: String,
    pub description: String,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub instructions: String,
    /// The model its file names (`model:`), for steps with it that name none (if their
    /// peer allows it); `inherit`, and names that aren't model names, are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `profile`, `factory` or `plugin`.
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// For a factory agent: the release it is (its active one, or the one named).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// For a deprecated factory agent: what plans should use instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
    /// What its file has that isn't used here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Reads an agent file: its front matter (name, description, skills, MCP servers) and
/// instructions. `fallback` names it when the front matter doesn't.
pub fn parse_agent(text: &str, fallback: &str) -> Result<AgentDef> {
    let (fields, body) = front_matter(text);
    let one = |key: &str| {
        fields
            .get(key)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_default()
    };
    let name = Some(one("name").trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    validate_name(&name)
        .with_context(|| format!("the agent's name {name:?} isn't usable; rename it"))?;
    let skills: Vec<String> = ["skills", "skill"]
        .iter()
        .flat_map(|k| fields.get(*k).cloned().unwrap_or_default())
        .collect();
    let mcp: Vec<String> = ["mcp-servers", "mcpServers", "mcp"]
        .iter()
        .flat_map(|k| fields.get(*k).cloned().unwrap_or_default())
        .collect();
    for (what, names) in [("skill", &skills), ("MCP server", &mcp)] {
        if let Some(bad) = names.iter().find(|n| validate_name(n).is_err()) {
            bail!("agent '{name}' names the {what} {bad:?}, which isn't a usable name");
        }
    }
    let mut notes = Vec::new();
    if fields.contains_key("tools") {
        notes.push(
            "its tools list is left out: what a step may do is set by the folder's owner".into(),
        );
    }
    let model = match one("model").trim() {
        "" => None,
        m if m.eq_ignore_ascii_case("inherit") => None,
        m if crate::models::check_name(m).is_ok() => Some(m.to_owned()),
        m => {
            notes.push(format!("its model {m:?} isn't a model name: left out"));
            None
        }
    };
    let instructions = body.trim().to_owned();
    if instructions.is_empty() {
        bail!("agent '{name}' has no instructions after its front matter");
    }
    Ok(AgentDef {
        name,
        description: one("description"),
        skills,
        mcp,
        instructions,
        model,
        source: "profile",
        plugin: None,
        version: None,
        deprecated: None,
        notes,
    })
}

/// An agent of an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginAgentRef {
    pub plugin: String,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Skills {
    dir: PathBuf,
    plugins: Vec<PluginSkillRef>,
    /// The profile's own agents, next to its skills (`<profile>/agents`).
    agents_dir: PathBuf,
    plugin_agents: Vec<PluginAgentRef>,
    /// The profile's agent factory: its agents' releases (see [`crate::factory::release`]).
    factory: Option<crate::factory::FactoryStore>,
    /// The identity key of the factory's owner, read when a pinned release is checked.
    factory_owner: Option<FactoryOwner>,
    /// Where the profile's linked repositories are listed (see [`Skills::with_linked_repos`]).
    linked_repos: Option<PathBuf>,
}

/// Reads the identity key of a factory's owner, which a release a plan pins must be signed
/// and evaluated by (see [`Skills::with_factory_owner`]).
#[derive(Clone)]
struct FactoryOwner(std::sync::Arc<dyn Fn() -> Result<String> + Send + Sync>);

impl std::fmt::Debug for FactoryOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FactoryOwner")
    }
}

/// What a step's folder has of its repository's own skills, for [`Skills::sections_in`].
#[derive(Default)]
struct FolderSkills {
    /// The skills the clone of the repository linked as the folder keeps.
    names: Vec<String>,
    /// What an error about a name none of the sources has says of them (see [`missing`]).
    checked: String,
}

/// The error for skill `name` when no source has it: built-in, profile and plugin skills,
/// then `repository`, what the step's folder's repository skills were (see [`FolderSkills`]).
fn missing(name: &str, repository: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "there is no skill '{name}': no built-in, profile or plugin skill has that name \
         (see proofkin skill list){repository}"
    )
}

impl Skills {
    /// The skills (and agents) of a profile whose own skills live in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            agents_dir: dir.with_file_name("agents"),
            dir,
            plugins: Vec::new(),
            plugin_agents: Vec::new(),
            factory: None,
            factory_owner: None,
            linked_repos: None,
        }
    }

    /// With the repositories linked to the profile, listed in `repos` (its `repos.json`, see
    /// [`crate::github::RepoStore`]): a step in one's folder may name a skill that only the
    /// repository keeps in `.proofkin/skills/`, as its clone here has it (see
    /// [`Skills::sections_in`]).
    pub fn with_linked_repos(mut self, repos: impl Into<PathBuf>) -> Self {
        self.linked_repos = Some(repos.into());
        self
    }

    /// With the released agents of the profile's agent factory, after its own agents and
    /// before its plugins'.
    pub fn with_factory(mut self, store: crate::factory::FactoryStore) -> Self {
        self.factory = Some(store);
        self
    }

    /// With `owner` reading the identity key of the factory's owner: a release a plan pins
    /// (`name@version`) is used only when that owner may use it by the factory's reuse rules
    /// ([`crate::factory::reuse::usable_release`]): signed by their key, on a report their
    /// agent signed. Without it, no pinned release is used.
    pub fn with_factory_owner(
        mut self,
        owner: impl Fn() -> Result<String> + Send + Sync + 'static,
    ) -> Self {
        self.factory_owner = Some(FactoryOwner(std::sync::Arc::new(owner)));
        self
    }

    /// With the agents of enabled plugins: (plugin, agent, its file).
    pub fn with_plugin_agents(mut self, agents: Vec<(String, String, PathBuf)>) -> Self {
        self.plugin_agents = agents
            .into_iter()
            .map(|(plugin, name, path)| PluginAgentRef { plugin, name, path })
            .collect();
        self
    }

    /// With the skills of enabled plugins: (plugin, skill, its `SKILL.md`).
    pub fn with_plugins(
        mut self,
        skills: Vec<(String, crate::plugins::PluginSkill, PathBuf)>,
    ) -> Self {
        self.plugins = skills
            .into_iter()
            .map(|(plugin, s, path)| PluginSkillRef {
                plugin,
                name: s.name,
                description: s.description,
                path,
            })
            .collect();
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where its owner's sharing of the profile's skills is kept (see
    /// [`crate::knowledge::scope`]).
    fn scope_path(&self) -> PathBuf {
        self.dir.join(scope::FILE)
    }

    /// What its owner set for the profile's skills' sharing.
    pub fn scopes(&self) -> Result<ScopeStore> {
        ScopeStore::load(&self.scope_path())
            .context("what the profile's skills may be shared with can't be read")
    }

    /// Profile skill `name`'s sharing now; none for a built-in or plugin skill, which goes
    /// wherever a step names it.
    pub fn sharing(&self, name: &str) -> Result<Option<Sharing>> {
        if self.own(name).is_none() {
            return Ok(None);
        }
        Ok(Some(scope::skill_sharing(self.scopes()?.get(name))))
    }

    /// Gives profile skill `name` the scope `scope`, as its owner says; returns its sharing
    /// now. Only the profile's own skills have scopes.
    pub fn set_scope(&self, name: &str, scope: Scope) -> Result<Sharing> {
        if self.own(name).is_none() {
            bail!(
                "'{name}' isn't a skill of your own: only your own skills have a scope; built-in \
                 and plugin skills go with every step that names them"
            );
        }
        ScopeStore::update(&self.scope_path(), |store| {
            let record = store.records.entry(name.to_owned()).or_default();
            record.scope = Some(scope);
            Ok(scope::skill_sharing(Some(record)))
        })
    }

    fn own(&self, name: &str) -> Option<String> {
        validate_name(name).ok()?;
        std::fs::read_to_string(self.dir.join(format!("{name}.md"))).ok()
    }

    fn built_in(name: &str) -> Option<&'static str> {
        BUILT_IN.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
    }

    /// The plugin skill `name` refers to: `<plugin>.<skill>`, or a short name no
    /// built-in or profile skill has.
    fn plugin(&self, name: &str) -> Option<&PluginSkillRef> {
        self.plugins
            .iter()
            .find(|s| format!("{}.{}", s.plugin, s.name) == name)
            .or_else(|| self.plugins.iter().find(|s| s.name == name))
    }

    /// The skill's full text (front matter included): the profile's own, else the built-in,
    /// else an enabled plugin's. A name none of them has fails, naming the sources checked.
    pub fn text(&self, name: &str) -> Result<String> {
        self.found(name)?.ok_or_else(|| missing(name, ""))
    }

    /// Whether a built-in, profile or plugin skill has `name`: [`Skills::text`] without the
    /// error that names the command listing them. A plugin's skill that can't be read fails.
    pub fn has(&self, name: &str) -> Result<bool> {
        Ok(self.found(name)?.is_some())
    }

    /// [`Skills::text`], or None when no built-in, profile or plugin skill has `name`.
    fn found(&self, name: &str) -> Result<Option<String>> {
        if let Some(text) = self.own(name) {
            return Ok(Some(text));
        }
        if let Some(text) = Self::built_in(name) {
            return Ok(Some(text.to_owned()));
        }
        let Some(skill) = self.plugin(name) else {
            return Ok(None);
        };
        let meta = std::fs::metadata(&skill.path).with_context(|| {
            format!(
                "skill '{name}' of plugin '{}' is missing; update the plugin",
                skill.plugin
            )
        })?;
        if meta.len() > MAX_SKILL_BYTES {
            bail!("skill '{name}' of plugin '{}' is over 64 KB", skill.plugin);
        }
        std::fs::read_to_string(&skill.path)
            .with_context(|| format!("reading skill '{name}' of plugin '{}'", skill.plugin))
            .map(Some)
    }

    /// The skills the clone of the repository linked as `folder` keeps in
    /// `.proofkin/skills/` (see [`crate::repository_skills::load`]), read as the plan
    /// drafter reads its plan conventions ([`crate::plan::conventions::Linked::load`]).
    fn folder_skills(&self, folder: Option<&str>) -> FolderSkills {
        use crate::repository_skills::DIR;
        let Some(folder) = folder else {
            return FolderSkills::default();
        };
        let none = |checked: String| FolderSkills {
            names: Vec::new(),
            checked,
        };
        let store = match &self.linked_repos {
            Some(path) => match crate::github::RepoStore::load(path) {
                Ok(store) => store,
                Err(e) => {
                    return none(format!(
                        ", and the repository skills ({DIR}/) of folder '{folder}' weren't \
                         checked: the linked repositories can't be read: {e:#}"
                    ));
                }
            },
            None => crate::github::RepoStore::default(),
        };
        let Some(repo) = store.repos.iter().find(|r| r.name == folder) else {
            return none(format!(
                ", and no repository is linked as folder '{folder}', so there are no \
                 repository skills ({DIR}/) to check"
            ));
        };
        let loaded = crate::repository_skills::load(&repo.path);
        let mut checked = format!(
            ", and the clone of {}, the repository linked as folder '{folder}', has none in \
             {DIR}/",
            repo.slug
        );
        if !loaded.left_out.is_empty() {
            checked += &format!(" (left out there: {})", loaded.left_out.join("; "));
        }
        FolderSkills {
            names: loaded.skills.into_iter().map(|s| s.name).collect(),
            checked,
        }
    }

    pub fn list(&self) -> Vec<SkillInfo> {
        let mut skills: Vec<SkillInfo> = BUILT_IN
            .iter()
            .map(|(name, text)| SkillInfo {
                name: (*name).to_owned(),
                description: parse(text).0,
                source: "built-in",
                plugin: None,
                front_matter_error: None,
            })
            .collect();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|_| path.extension().is_some_and(|e| e == "md"))
                    .filter(|n| validate_name(n).is_ok())
                else {
                    continue;
                };
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                skills.retain(|s| s.name != name);
                skills.push(SkillInfo {
                    name: name.to_owned(),
                    description: parse(&text).0,
                    source: "profile",
                    plugin: None,
                    front_matter_error: front_matter_error(&text).map(|e| e.to_string()),
                });
            }
        }
        for skill in &self.plugins {
            let short_taken = skills.iter().any(|s| s.name == skill.name);
            skills.push(SkillInfo {
                name: if short_taken {
                    format!("{}.{}", skill.plugin, skill.name)
                } else {
                    skill.name.clone()
                },
                description: skill.description.clone(),
                source: "plugin",
                plugin: Some(skill.plugin.clone()),
                front_matter_error: None,
            });
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// Adds or replaces a profile skill. Front matter YAML can't read is refused, saying where
    /// and what to do.
    pub fn add(&self, name: &str, text: &str) -> Result<()> {
        validate_name(name).context("invalid skill name")?;
        if text.trim().is_empty() {
            bail!("the skill is empty");
        }
        if text.len() as u64 > MAX_SKILL_BYTES {
            bail!("the skill is over 64 KB; skills go into prompts, keep them short");
        }
        if let Some(error) = front_matter_error(text) {
            return Err(error.into());
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join(format!("{name}.md")), text)?;
        Ok(())
    }

    /// Removes a profile skill (built-ins can't be removed, only replaced; a
    /// plugin's go with their plugin).
    pub fn remove(&self, name: &str) -> Result<bool> {
        validate_name(name).context("invalid skill name")?;
        match std::fs::remove_file(self.dir.join(format!("{name}.md"))) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(skill) = self.plugin(name) {
                    bail!(
                        "skill '{name}' comes with plugin '{}': turn the plugin off or remove it",
                        skill.plugin
                    );
                }
                if Self::built_in(name).is_some() {
                    bail!("'{name}' is built in: it can be replaced (skill add) but not removed");
                }
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The instructions for a prompt: each skill's body under a heading.
    pub fn instructions(&self, names: &[String]) -> Result<String> {
        self.instructions_in(names, None)
    }

    /// [`Skills::instructions`] for a step in `folder` (see [`Skills::sections_in`]).
    pub fn instructions_in(&self, names: &[String], folder: Option<&str>) -> Result<String> {
        Ok(self.sections_in(names, folder)?.0)
    }

    /// [`Skills::instructions`], with where each skill is in them for the worker.
    pub fn sections(&self, names: &[String]) -> Result<(String, Vec<SkillSection>)> {
        self.sections_in(names, None)
    }

    /// [`Skills::sections`] for a step in `folder`. A name that no built-in, profile or plugin
    /// skill has, but the repository linked as `folder` keeps (see
    /// [`Skills::with_linked_repos`]), gets no text or section: the worker that runs the step
    /// puts the repository's skill in its prompt (see [`crate::repository_skills`]). A name
    /// no source has fails, naming each source checked.
    pub fn sections_in(
        &self,
        names: &[String],
        folder: Option<&str>,
    ) -> Result<(String, Vec<SkillSection>)> {
        let found = self.gather(names, folder, None)?;
        Ok((found.text, found.sections))
    }

    /// [`Skills::sections_in`] for a plan step's prompt: a private profile skill is left out,
    /// and each profile skill is named with its scope and where its section is, so the step's
    /// send leaves it out of the prompt of a peer outside its scope (see
    /// [`crate::knowledge::scope`]). Sharing that can't be read is an error.
    pub fn step_sections(&self, names: &[String], folder: Option<&str>) -> Result<StepSkills> {
        let scopes = self.scopes()?;
        self.gather(names, folder, Some(&scopes))
    }

    /// The sections of the skills `names`, for a step in `folder`; with `scopes`, its profile
    /// skills named as parts, the private ones left out.
    fn gather(
        &self,
        names: &[String],
        folder: Option<&str>,
        scopes: Option<&ScopeStore>,
    ) -> Result<StepSkills> {
        let mut found = StepSkills::default();
        // The folder's repository skills, read once a name needs them.
        let mut in_folder: Option<FolderSkills> = None;
        for name in names {
            // Only the owner's own skills may override a repository's.
            let own = self.own(name);
            let full = match &own {
                Some(own) => own.clone(),
                None => match self.found(name)? {
                    Some(full) => full,
                    None => {
                        let repository =
                            in_folder.get_or_insert_with(|| self.folder_skills(folder));
                        if !repository.names.contains(name) {
                            return Err(missing(name, &repository.checked));
                        }
                        continue;
                    }
                },
            };
            let body = parse(&full).1.trim();
            let section = format!("\n### Skill: {name}\n{body}\n");
            if let (Some(_), Some(scopes)) = (&own, scopes) {
                let sharing = scope::skill_sharing(scopes.get(name));
                let mut part = Part::of(Kind::Skill, name, sharing.scope, body);
                let private = part.scope == Scope::Private;
                if !private {
                    part.at = Some(Span {
                        start: found.text.len(),
                        len: section.len(),
                    });
                }
                found.parts.push(part);
                if private {
                    continue;
                }
            }
            found.text += &section;
            found.sections.push(SkillSection {
                name: name.clone(),
                len: body.len(),
                sha256: crate::evidence::sha256_hex(body.as_bytes()),
                overrides_repository: own.as_deref().is_some_and(overrides_repository),
            });
        }
        Ok(found)
    }

    /// A file that goes into prompts, at most 64 KB.
    fn read_prompt_file(path: &Path, what: &str) -> Result<String> {
        let meta = std::fs::metadata(path).with_context(|| format!("{what} is missing"))?;
        if meta.len() > MAX_SKILL_BYTES {
            bail!("{what} is over 64 KB; it goes into prompts, keep it short");
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {what}"))?;
        Ok(text.trim_start_matches('\u{feff}').to_owned())
    }

    fn own_agent(&self, name: &str) -> Option<PathBuf> {
        validate_name(name).ok()?;
        Some(self.agents_dir.join(format!("{name}.md"))).filter(|p| p.is_file())
    }

    /// The plugin agent `name` refers to: `<plugin>.<agent>`, or a short name no
    /// profile agent has.
    fn plugin_agent(&self, name: &str) -> Option<&PluginAgentRef> {
        self.plugin_agents
            .iter()
            .find(|a| format!("{}.{}", a.plugin, a.name) == name)
            .or_else(|| {
                (self.own_agent(name).is_none())
                    .then(|| self.plugin_agents.iter().find(|a| a.name == name))
                    .flatten()
            })
    }

    /// The agent `name` refers to (named so): the profile's own, else the factory's active
    /// release of it, else a plugin's; `name@version` is that release of a factory agent. A
    /// plugin agent's skills are its plugin's skills when it has one by that name. A retired
    /// factory agent is refused, with its replacement.
    pub fn agent(&self, name: &str) -> Result<AgentDef> {
        if let Some((base, version)) = name.split_once('@') {
            return self.factory_agent(base, Some(version))?.ok_or_else(|| {
                anyhow::anyhow!("there is no factory agent '{base}' (see proofkin factory list)")
            });
        }
        if let Some(path) = self.own_agent(name) {
            let mut def = parse_agent(
                &Self::read_prompt_file(&path, &format!("agent '{name}'"))?,
                name,
            )?;
            def.name = name.to_owned();
            return Ok(def);
        }
        if let Some(def) = self.factory_agent(name, None)? {
            return Ok(def);
        }
        let Some(a) = self.plugin_agent(name) else {
            bail!("there is no agent '{name}' (see proofkin agent list)");
        };
        let what = format!("agent '{name}' of plugin '{}'", a.plugin);
        let text = Self::read_prompt_file(&a.path, &what).context("update the plugin")?;
        let mut def = parse_agent(&text, &a.name)?;
        def.name = name.to_owned();
        def.skills = def
            .skills
            .into_iter()
            .map(|s| {
                if self
                    .plugins
                    .iter()
                    .any(|p| p.plugin == a.plugin && p.name == s)
                {
                    format!("{}.{s}", a.plugin)
                } else {
                    s
                }
            })
            .collect();
        def.source = "plugin";
        def.plugin = Some(a.plugin.clone());
        Ok(def)
    }

    /// Factory agent `name`'s release `version` (its active one by default), verified: its
    /// agent file's instructions with its skills', the MCP servers it asks for and the model
    /// it was released on. `None`: the factory has no such agent, or it has no active
    /// release. A retired agent, an unknown version and a release that doesn't verify are
    /// errors.
    fn factory_agent(&self, name: &str, version: Option<&str>) -> Result<Option<AgentDef>> {
        Ok(self.factory_release(name, version)?.map(|(def, _)| def))
    }

    /// The factory release `label` (`name@version`) names, as a plan step pinned to it runs
    /// it (#3048): verified, released, its agent not retired, and usable by the factory's
    /// owner by its reuse rules (#3046: signed by their key, on a report their agent signed),
    /// with where it came from. `None`: `label` names no version. Fails, naming why, when the
    /// release can't be used.
    pub fn agent_release(&self, label: &str) -> Result<Option<crate::plan::AgentRelease>> {
        Ok(self.agent_release_needs(label)?.map(|(release, _)| release))
    }

    /// [`Skills::agent_release`] with what the release needs where it works: the capabilities
    /// its signed manifest asks for.
    pub fn agent_release_needs(
        &self,
        label: &str,
    ) -> Result<
        Option<(
            crate::plan::AgentRelease,
            crate::factory::blueprint::Capabilities,
        )>,
    > {
        let Some((name, version)) = label.split_once('@') else {
            return Ok(None);
        };
        let (_, release) = self.factory_release(name, Some(version))?.ok_or_else(|| {
            anyhow::anyhow!("there is no factory agent '{name}' (see proofkin factory list)")
        })?;
        Ok(Some((
            crate::plan::AgentRelease::of(&release),
            release.manifest.capabilities,
        )))
    }

    /// [`Skills::factory_agent`] with the verified release it is.
    fn factory_release(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> Result<Option<(AgentDef, crate::factory::release::Release)>> {
        use crate::factory::release;
        let Some(store) = &self.factory else {
            return Ok(None);
        };
        if validate_name(name).is_err() {
            return Ok(None);
        }
        let Some(state) = store.state(name)? else {
            return Ok(None);
        };
        let note = crate::factory::lifecycle::plan_note(&state);
        if let Some((true, why)) = &note {
            bail!("{why}");
        }
        let pinned = version.is_some();
        let version = match (version, &state.active_version) {
            (Some(v), _) => v.to_owned(),
            (None, Some(v)) => v.clone(),
            (None, None) => return Ok(None),
        };
        let found = release::load(store, name, &version)?;
        if found.state != release::ReleaseState::Released {
            bail!(
                "release {version} of {name} is {}: plans use released releases",
                found.state
            );
        }
        if pinned {
            let owner = self.factory_owner.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "release {version} of {name} can't be checked: the factory's owner isn't \
                     known here"
                )
            })?;
            let owner_id = (owner.0)()?;
            if let Err(why) =
                crate::factory::reuse::usable_release(store, &owner_id, name, &version)
            {
                bail!(
                    "release {version} of {name} isn't usable here ({why}): plans pin releases \
                     their owner evaluated and authorized"
                );
            }
        }
        let build = release::build_of(store, name, &version)?;
        let model = found
            .manifest
            .model
            .chosen
            .model
            .clone()
            .filter(|m| crate::models::check_name(m).is_ok());
        let def = AgentDef {
            name: name.to_owned(),
            description: found.manifest.purpose.clone(),
            skills: Vec::new(),
            mcp: found
                .manifest
                .capabilities
                .mcp
                .iter()
                .map(|m| m.server.clone())
                .collect(),
            instructions: release::body(&build)?,
            model,
            source: "factory",
            plugin: None,
            version: Some(version),
            deprecated: note.map(|(_, why)| why),
            notes: Vec::new(),
        };
        Ok(Some((def, found)))
    }

    /// The factory's agents plans can use: each one's active release.
    fn factory_agents(&self) -> Vec<AgentDef> {
        let Some(store) = &self.factory else {
            return Vec::new();
        };
        store
            .names()
            .unwrap_or_default()
            .iter()
            .filter_map(|name| self.factory_agent(name, None).ok().flatten())
            .collect()
    }

    /// Every agent: the profile's own, the factory's, then plugins' (by short name
    /// when no other agent has it). One that can't be read is left out.
    pub fn agents(&self) -> Vec<AgentDef> {
        self.list_agents(true)
    }

    /// The profile's and plugins' agents, without loading unrelated factory releases.
    pub(crate) fn non_factory_agents(&self) -> Vec<AgentDef> {
        self.list_agents(false)
    }

    fn list_agents(&self, include_factory: bool) -> Vec<AgentDef> {
        let mut names: Vec<String> = std::fs::read_dir(&self.agents_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                path.extension().is_some_and(|x| x == "md").then_some(())?;
                path.file_stem()?.to_str().map(str::to_owned)
            })
            .filter(|n| validate_name(n).is_ok())
            .collect();
        names.sort();
        let mut agents: Vec<AgentDef> = names.iter().filter_map(|n| self.agent(n).ok()).collect();
        if include_factory {
            for def in self.factory_agents() {
                if !agents.iter().any(|x| x.name == def.name) {
                    agents.push(def);
                }
            }
        }
        for a in &self.plugin_agents {
            // Even when omitted from the list, a factory agent can take a plugin's short name.
            let taken = agents.iter().any(|x| x.name == a.name)
                || (!include_factory
                    && self.factory_agent(&a.name, None).is_ok_and(|d| d.is_some()));
            let reference = if taken {
                format!("{}.{}", a.plugin, a.name)
            } else {
                a.name.clone()
            };
            if let Ok(def) = self.agent(&reference) {
                agents.push(def);
            }
        }
        if !include_factory {
            agents.retain(|a| a.source != "factory");
        }
        agents
    }

    /// Adds or replaces a profile agent; the skills it follows must exist. Front matter YAML
    /// can't read is refused, saying where and what to do.
    pub fn add_agent(&self, name: &str, text: &str) -> Result<AgentDef> {
        validate_name(name).context("invalid agent name")?;
        if text.len() as u64 > MAX_SKILL_BYTES {
            bail!("the agent is over 64 KB; it goes into prompts, keep it short");
        }
        if let Some(error) = front_matter_error(text) {
            return Err(error.into());
        }
        let def = parse_agent(text, name)?;
        for skill in &def.skills {
            self.text(skill)
                .with_context(|| format!("agent '{name}' follows skill '{skill}'"))?;
        }
        std::fs::create_dir_all(&self.agents_dir)?;
        std::fs::write(self.agents_dir.join(format!("{name}.md")), text)?;
        self.agent(name)
    }

    /// Removes a profile agent (a plugin's go with their plugin).
    pub fn remove_agent(&self, name: &str) -> Result<bool> {
        validate_name(name).context("invalid agent name")?;
        match std::fs::remove_file(self.agents_dir.join(format!("{name}.md"))) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(a) = self.plugin_agent(name) {
                    bail!(
                        "agent '{name}' comes with plugin '{}': turn the plugin off or remove it",
                        a.plugin
                    );
                }
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The profile's own skills read as `any` until their owner gives one a scope (#1551), and
    /// only they take one: built-in and plugin skills go wherever a step names them. A private
    /// skill stays out of a step's sections, and the step's other profile skills are named with
    /// their scopes and where they are.
    #[test]
    fn existing_skills_read_as_any_and_a_private_one_stays_out_of_a_steps_sections() {
        use crate::knowledge::scope::Why;
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        skills.add("house-style", "Use tabs.").unwrap();
        skills.add("pricing", "Quote our margins.").unwrap();
        let sharing = skills.sharing("house-style").unwrap().unwrap();
        assert_eq!((sharing.scope, sharing.why), (Scope::Any, Why::Default));
        assert_eq!(skills.sharing("code-review").unwrap(), None, "built in");
        assert!(skills.set_scope("code-review", Scope::Own).is_err());
        let private = skills.set_scope("pricing", Scope::Private).unwrap();
        assert_eq!((private.scope, private.why), (Scope::Private, Why::Chosen));

        let names: Vec<String> = ["house-style", "pricing", "code-review"]
            .map(str::to_owned)
            .to_vec();
        let found = skills.step_sections(&names, None).unwrap();
        assert!(!found.text.contains("margins"), "{}", found.text);
        let sent: Vec<&str> = found.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(sent, ["house-style", "code-review"]);
        let parts: Vec<(&str, &Scope, bool)> = found
            .parts
            .iter()
            .map(|p| (p.name.as_str(), &p.scope, p.at.is_some()))
            .collect();
        assert_eq!(
            parts,
            [
                ("house-style", &Scope::Any, true),
                ("pricing", &Scope::Private, false)
            ]
        );
        let at = found.parts[0].at.unwrap();
        assert_eq!(
            &found.text[at.start..at.start + at.len],
            "\n### Skill: house-style\nUse tabs.\n"
        );
    }

    #[test]
    fn built_in_skills_are_listed_and_profile_skills_replace_them() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let all = skills.list();
        assert_eq!(all.len(), BUILT_IN.len());
        assert!(
            all.iter()
                .all(|s| !s.description.is_empty() && s.source == "built-in")
        );
        let review = skills.instructions(&["security-review".into()]).unwrap();
        assert!(review.starts_with("\n### Skill: security-review\n# Security review"));
        assert!(!review.contains("description:"), "front matter is left out");

        skills
            .add(
                "security-review",
                "---\nname: security-review\ndescription: Ours\n---\nUse our checklist.",
            )
            .unwrap();
        skills.add("house-style", "Write British English.").unwrap();
        let mine = skills.list();
        let ours = mine.iter().find(|s| s.name == "security-review").unwrap();
        assert_eq!(
            (ours.description.as_str(), ours.source),
            ("Ours", "profile")
        );
        assert!(mine.iter().any(|s| s.name == "house-style"));
        let text = skills
            .instructions(&["security-review".into(), "house-style".into()])
            .unwrap();
        assert!(text.contains("Use our checklist.") && text.contains("Write British English."));
        assert!(skills.instructions(&["nope".into()]).is_err());
        assert!(skills.add("../x", "y").is_err());
        assert!(skills.remove("security-review").unwrap());
        assert!(
            skills
                .text("security-review")
                .unwrap()
                .contains("Security review"),
            "built-in again"
        );
    }

    #[test]
    fn the_diagnose_skill_is_built_in_and_says_to_read_first_and_never_weaken_a_test() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let listed = skills.list();
        let diagnose = listed.iter().find(|s| s.name == "diagnose").unwrap();
        assert_eq!(diagnose.source, "built-in");
        assert!(diagnose.description.starts_with("Diagnosing"));
        let text = skills.instructions(&["diagnose".into()]).unwrap();
        assert!(text.starts_with("\n### Skill: diagnose\n# Diagnose"));
        for rule in [
            "## 1. Read before you act",
            "`<peer> stopped before it finished the task`",
            "take it over with a resume by hand",
            "cancels the boss's retry",
            "another connected peer that shares the",
            "Review every commit the boss adds",
            "`git diff <merge>^2 <merge>`",
            "## 5. Never weaken a test",
        ] {
            assert!(text.contains(rule), "{rule}");
        }
    }

    /// Where a skill's Markdown links go, outside code: fenced blocks and inline code are
    /// examples, not links.
    fn link_targets(text: &str) -> Vec<String> {
        let mut fenced = false;
        let mut targets = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
            for prose in line.split('`').step_by(2) {
                let mut rest = prose;
                while let Some(at) = rest.find("](") {
                    let after = &rest[at + 2..];
                    let end = after.find(')').unwrap_or(after.len());
                    targets.push(after[..end].trim().to_owned());
                    rest = &after[end..];
                }
            }
        }
        targets
    }

    /// The skills a skill names as `name` skill, outside fenced blocks.
    fn skills_named(text: &str) -> Vec<String> {
        let mut fenced = false;
        let mut named = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            let pieces: Vec<&str> = line.split('`').collect();
            for (code, after) in pieces.iter().zip(&pieces[1..]).skip(1).step_by(2) {
                if !fenced && after.starts_with(" skill") && !after.starts_with(" skills") {
                    named.push((*code).to_owned());
                }
            }
        }
        named
    }

    #[test]
    fn every_skill_file_has_its_name_and_description_and_links_only_to_what_exists() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = root.join("skills");
        let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "md"))
            .map(|path| {
                let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
                (name, std::fs::read_to_string(&path).unwrap())
            })
            .collect();
        files.sort();
        // Each file is a built-in skill, but the lead's instructions (see crate::develop).
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        let mut built_in: Vec<&str> = BUILT_IN.iter().map(|(name, _)| *name).collect();
        built_in.push("lead");
        built_in.sort_unstable();
        assert_eq!(names, built_in);

        let repo = "https://github.com/mcbelton/proofkin/";
        let mut links = 0;
        for (name, text) in &files {
            if let Some((_, built)) = BUILT_IN.iter().find(|(n, _)| n == name) {
                assert_eq!(built, text, "{name}: built in from its file");
            }
            let (fields, body) = front_matter(text);
            assert_eq!(
                front_matter_error(text),
                None,
                "{name}: YAML reads its front matter"
            );
            assert_eq!(fields["name"], [name.as_str()], "{name}: its name");
            let description = &fields["description"];
            assert!(
                description.len() == 1 && !description[0].is_empty(),
                "{name}: its description"
            );
            assert_eq!(parse(text).0, description[0], "{name}: listed as written");
            let keys: Vec<&String> = fields.keys().collect();
            assert_eq!(keys, ["description", "name"], "{name}: its front matter");
            assert!(
                body.starts_with("# "),
                "{name}: a title after its front matter"
            );

            for target in link_targets(body) {
                links += 1;
                let file = target.split('#').next().unwrap_or_default();
                if file.is_empty() {
                    assert!(target.len() > 1, "{name}: an empty link");
                    continue;
                }
                let path = if let Some(file) = file.strip_prefix(repo) {
                    if file.starts_with("issues/") || file.starts_with("pull/") {
                        continue;
                    }
                    let Some(file) = file.strip_prefix("blob/main/") else {
                        panic!("{name} links to {target}: not a file on main");
                    };
                    root.join(file)
                } else {
                    assert!(!file.starts_with("http://"), "{name} links to {target}");
                    if file.starts_with("https://") {
                        continue;
                    }
                    dir.join(file)
                };
                assert!(path.exists(), "{name} links to {target}: not found");
            }
            for skill in skills_named(body) {
                assert!(
                    BUILT_IN.iter().any(|(n, _)| *n == skill),
                    "{name} names the skill {skill}: not built in"
                );
            }
        }
        assert!(links >= 3, "{links} links");
    }

    /// The skills updated from practice (diagnose, code-review, the lead's) and the new ones
    /// (split-move, release-batch) load, each saying when it applies and what it checks, and
    /// are offered where they apply: in the skills a plan is drafted with, as the peer
    /// review's skill, and in the lead's instructions.
    #[test]
    fn the_skills_from_practice_load_and_are_offered_where_they_apply() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let listed = skills.list();
        let offered = crate::team::skills_text(&listed);
        let applies = ["**When it applies**", "**What it checks**"];
        let cases: [(&str, &str, &[&str]); 4] = [
            (
                "diagnose",
                "# Diagnose",
                &[
                    "### Stalls: each signal and its safe fix",
                    "| CI that never started (",
                    "**Run CI again** on the card (`POST /api/pr/run-ci`)",
                    "| A step waiting on its own `proofkin` status (",
                    "**Retry** (`POST /api/pr/retry`) works the status out again",
                    "| A ship step waiting on paused peers |",
                    "Treat a paused peer as unavailable",
                    "| A plan waiting on an issue that stayed open after its work was done |",
                    "Never close an issue whose work isn't done just to start a plan.",
                ],
            ),
            (
                "code-review",
                "# Review a change",
                &[
                    "Open an inline thread only for a real finding",
                    "Never duplicate what a running round is doing.",
                    "Judge each comment against the code and the tests before you fix",
                    "Never resolve a person's thread without a fix or evidence.",
                ],
            ),
            (
                "split-move",
                "# Split a large file as a plain move",
                &[
                    "## Verify it by script",
                    "- **The same tests, by name.**",
                    "- **Path-only edits outside the split.**",
                    "- **Parts that concatenate byte-identical to the original.**",
                ],
            ),
            (
                "release-batch",
                "# Release a batch",
                &[
                    "The `release-notes` skill writes its notes",
                    "2. **Version gates.**",
                    "3. **Bump.**",
                    "4. **Tag.**",
                    "5. **Verify the assets.**",
                    "6. **Deploy the boss.**",
                    "7. **Upgrade the workers.**",
                ],
            ),
        ];
        for (name, title, says) in cases {
            let skill = listed.iter().find(|s| s.name == name).unwrap();
            assert_eq!(skill.source, "built-in", "{name}");
            let line = format!("- {name}: {}\n", skill.description);
            assert!(offered.contains(&line), "{name} is offered: {offered}");
            let text = skills.instructions(&[name.to_owned()]).unwrap();
            assert!(
                text.starts_with(&format!("\n### Skill: {name}\n{title}")),
                "{text}"
            );
            for said in applies.iter().chain(says) {
                assert!(text.contains(said), "{name}: {said}");
            }
        }
        assert_eq!(crate::pulls::peer_review::DEFAULT_SKILL, "code-review");

        let lead = crate::develop::instructions();
        for said in applies.into_iter().chain([
            "- **Proofkin drafts the plans and merges the pull requests.**",
            "- **A person's review thread is never resolved without a fix or evidence.**",
            "- **Release waits promptly.**",
            "- **Don't overload a machine.**",
            "- **Paused peers are unavailable.**",
            "Open threads only",
            "The `release-batch` skill says what each step checks.",
        ]) {
            assert!(lead.contains(said), "the lead: {said}");
        }
        // The skills the lead gives steps are built in.
        for name in [
            "implement-change",
            "code-review",
            "diagnose",
            "split-move",
            "release-batch",
            "release-notes",
        ] {
            assert!(
                lead.contains(&format!("`{name}`")),
                "the lead offers {name}"
            );
            assert!(
                listed
                    .iter()
                    .any(|s| s.name == name && s.source == "built-in")
            );
        }
    }

    #[test]
    fn plugin_skills_are_found_by_name_or_as_plugin_dot_skill_and_skill_files_import() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("team");
        for (folder, text) in [
            (
                "release",
                "---\nname: changelog\ndescription: Notes\n---\nWrite notes.",
            ),
            (
                "review",
                "---\nname: code-review\ndescription: Theirs\n---\nTheir review.",
            ),
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("SKILL.md"), text).unwrap();
        }
        let skill = |name: &str, folder: &str| {
            (
                "team".to_owned(),
                crate::plugins::PluginSkill {
                    name: name.into(),
                    description: String::new(),
                    path: format!("{folder}/SKILL.md"),
                },
                root.join(folder).join("SKILL.md"),
            )
        };
        let skills = Skills::new(dir.path().join("skills")).with_plugins(vec![
            skill("changelog", "release"),
            skill("code-review", "review"),
        ]);
        let use_ = |name: &str| skills.instructions(&[name.to_owned()]).unwrap();
        assert!(
            use_("changelog").contains("Write notes."),
            "by name when no other skill has it"
        );
        assert!(
            use_("team.code-review").contains("Their review."),
            "always as plugin.skill"
        );
        assert!(
            !use_("code-review").contains("Their review."),
            "the built-in keeps its name"
        );
        let listed = skills.list();
        assert!(
            listed
                .iter()
                .any(|s| s.name == "changelog" && s.plugin.as_deref() == Some("team"))
        );
        assert!(
            listed
                .iter()
                .any(|s| s.name == "team.code-review" && s.source == "plugin")
        );
        let err = skills.remove("changelog").unwrap_err().to_string();
        assert!(err.contains("comes with plugin 'team'"), "{err}");

        // Importing: a SKILL.md, the folder holding one, or a Markdown file.
        let (name, text) = read_skill_file(&root.join("release")).unwrap();
        assert_eq!(
            (name.as_str(), text.contains("Write notes.")),
            ("changelog", true)
        );
        std::fs::write(dir.path().join("house-style.md"), "Write plainly.").unwrap();
        assert_eq!(
            read_skill_file(&dir.path().join("house-style.md"))
                .unwrap()
                .0,
            "house-style"
        );
        std::fs::write(dir.path().join("big.md"), "x".repeat(70 * 1024)).unwrap();
        assert!(
            read_skill_file(&dir.path().join("big.md")).is_err(),
            "over 64 KB"
        );
        assert!(read_skill_file(&dir.path().join("nothing-here")).is_err());
        assert_eq!(
            front_matter_name("---\nname: \"x-y\"\n---\nz"),
            Some("x-y".into())
        );
    }

    #[test]
    fn agent_files_name_their_skills_and_mcp_servers_in_any_list_form() {
        let (fields, body) = front_matter(
            "---\nname: reviewer\ndescription: Reviews things, carefully\nskills: [a, \"b\"]\ntools: Read, Grep\nmcp-servers:\n  semgrep:\n    type: local\n    command: semgrep\n  github:\n    url: x\nskill:\n- c\n- d\n---\n- a list in the body stays\n",
        );
        assert_eq!(fields["description"], ["Reviews things, carefully"]);
        assert_eq!(fields["skills"], ["a", "b"]);
        assert_eq!(fields["skill"], ["c", "d"]);
        assert_eq!(fields["tools"], ["Read", "Grep"]);
        assert_eq!(fields["mcp-servers"], ["semgrep", "github"]);
        assert_eq!(body, "- a list in the body stays\n");

        let def = parse_agent(
            "---\ndescription: d\nskills: [a, b]\nmcp: [semgrep]\nmodel: sonnet\n---\nBe careful.",
            "fallback",
        )
        .unwrap();
        assert_eq!(
            (def.name.as_str(), def.skills.as_slice(), def.mcp.as_slice()),
            (
                "fallback",
                &["a".to_owned(), "b".to_owned()][..],
                &["semgrep".to_owned()][..]
            )
        );
        assert_eq!(def.instructions, "Be careful.");
        // Its model is kept, for steps with it that name none.
        assert_eq!(def.model.as_deref(), Some("sonnet"));
        assert!(def.notes.is_empty(), "{:?}", def.notes);
        let inherit = parse_agent("---\nmodel: inherit\n---\nHi", "x").unwrap();
        assert_eq!(inherit.model, None);
        let odd = parse_agent("---\nmodel: \"two words\"\n---\nHi", "x").unwrap();
        assert_eq!(odd.model, None);
        assert!(
            odd.notes[0].contains("isn't a model name"),
            "{:?}",
            odd.notes
        );
        assert!(
            parse_agent("---\nname: x\n---\n", "x").is_err(),
            "no instructions"
        );
        assert!(parse_agent("---\nskills: [../up]\n---\nHi", "x").is_err());
    }

    #[test]
    fn agents_come_from_the_profile_and_plugins_with_their_plugins_skills() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        std::fs::create_dir_all(plugin.join("skills/security-review")).unwrap();
        std::fs::create_dir_all(plugin.join("agents")).unwrap();
        std::fs::write(
            plugin.join("skills/security-review/SKILL.md"),
            "---\nname: security-review\ndescription: Ours\n---\nUse the plugin's checklist.",
        )
        .unwrap();
        let agent_file = plugin.join("agents/sec.md");
        std::fs::write(
            &agent_file,
            "---\nname: sec\ndescription: Security reviewer\nskills: [security-review, code-review]\nmcp-servers: [semgrep]\n---\nAct as a security engineer.",
        )
        .unwrap();
        let skill = crate::plugins::PluginSkill {
            name: "security-review".into(),
            description: "Ours".into(),
            path: "skills/security-review/SKILL.md".into(),
        };
        let skills = Skills::new(dir.path().join("profile/skills"))
            .with_plugins(vec![(
                "acme".into(),
                skill,
                plugin.join("skills/security-review/SKILL.md"),
            )])
            .with_plugin_agents(vec![("acme".into(), "sec".into(), agent_file)]);

        // A plugin agent: its plugin's own skill, not the built-in of that name.
        let sec = skills.agent("sec").unwrap();
        assert_eq!(sec.skills, ["acme.security-review", "code-review"]);
        assert_eq!(
            (sec.source, sec.plugin.as_deref()),
            ("plugin", Some("acme"))
        );
        assert!(
            skills
                .instructions(&sec.skills)
                .unwrap()
                .contains("Use the plugin's checklist.")
        );
        assert_eq!(skills.agent("acme.sec").unwrap().name, "acme.sec");

        // The profile's own agent of that name comes first; the plugin's stays reachable.
        assert!(
            skills
                .add_agent("sec", "---\nskills: [nope]\n---\nHi")
                .is_err(),
            "unknown skill"
        );
        let mine = skills
            .add_agent(
                "sec",
                "---\ndescription: Mine\nskills: [code-review]\n---\nBe brief.",
            )
            .unwrap();
        assert_eq!(
            (mine.source, mine.instructions.as_str()),
            ("profile", "Be brief.")
        );
        let names: Vec<(String, &str)> = skills
            .agents()
            .into_iter()
            .map(|a| (a.name, a.source))
            .collect();
        assert_eq!(
            names,
            [
                ("sec".to_owned(), "profile"),
                ("acme.sec".to_owned(), "plugin")
            ]
        );
        assert!(
            skills
                .remove_agent("acme.sec")
                .unwrap_err()
                .to_string()
                .contains("comes with plugin 'acme'")
        );
        assert!(skills.remove_agent("sec").unwrap());
        assert_eq!(skills.agent("sec").unwrap().source, "plugin");
        assert!(skills.agent("ghost").is_err());
    }

    /// Front matter reads `description:` as YAML does (#2033), through parse and front_matter
    /// alike: on one line, continued on indented lines, a folded (`>`, `>-`, `>+`) or literal
    /// (`|`, with an indentation digit) block, and in double or single quotes with their
    /// escapes, on one line or several. A CRLF file reads as its LF one, and an agent's
    /// description reads the same.
    #[test]
    fn front_matter_reads_folded_literal_continued_and_quoted_values_whole() {
        let cases = [
            ("description: One line", "One line"),
            (
                "description: Use it when runtime calls fail\n  to get or set values\n\n  of a \
                 section",
                "Use it when runtime calls fail to get or set values\nof a section",
            ),
            (
                "description: >\n  Use it when runtime calls\n  fail to get values\n\n  Twice.",
                "Use it when runtime calls fail to get values\nTwice.\n",
            ),
            (
                "description: >-\n  Use it when\n  calls fail",
                "Use it when calls fail",
            ),
            ("description: >+\n  Kept\n", "Kept\n\n"),
            (
                "description: |\n  Use it when:\n    - calls fail\n  # not a comment",
                "Use it when:\n  - calls fail\n# not a comment\n",
            ),
            ("description: |2-\n    indented\n  less", "  indented\nless"),
            (
                "description: \"Use it: when \\\"calls\\\" fail\\x21\\n\n  and \\\n  more\"",
                "Use it: when \"calls\" fail!\n and more",
            ),
            (
                "description: 'It''s #1: \\plain\\,\n\n  folded'",
                "It's #1: \\plain\\,\nfolded",
            ),
            (
                "description: \"Fix #12: done\" # a comment",
                "Fix #12: done",
            ),
            (
                "description:\n  On the line\n  under it",
                "On the line under it",
            ),
        ];
        for (lines, whole) in cases {
            let lf = format!("---\nname: x\n{lines}\nmodel: m\n---\nBody\n");
            let crlf = lf.replace('\n', "\r\n");
            for text in [lf, crlf] {
                assert_eq!(front_matter_error(&text), None, "{text:?}");
                assert_eq!(parse(&text).0, whole, "{text:?}");
                let (fields, body) = front_matter(&text);
                assert_eq!(fields["description"], [whole], "{text:?}");
                assert_eq!(fields["name"], ["x"]);
                assert_eq!(fields["model"], ["m"]);
                assert_eq!(body.trim_end(), "Body");
                assert_eq!(parse_agent(&text, "y").unwrap().description, whole);
            }
        }
    }

    /// Front matter YAML can't read gives its key, its first line at fault, counted from the
    /// file's first line, and what to do (#2033), and the rest reads as far as it can: the
    /// owner's skill with a continuation at column 0, ": " in a value without quotes, a quote or
    /// a bracket left open, and the rest. Front matter YAML reads is never refused, with lists,
    /// maps, comments and keys this reader doesn't use.
    #[test]
    fn front_matter_yaml_cant_read_says_its_key_line_and_fix_and_reads_what_it_can() {
        let plex = "---\nname: plex\ndescription: Use it when runtime calls fail to get or\nset \
                    values\n---\nTroubleshoot.\n";
        let error = front_matter_error(plex).unwrap();
        assert_eq!(
            error.to_string(),
            "description, line 4: indent a continuation line, or put the description on one line"
        );
        assert_eq!((error.key.as_str(), error.line), ("description", 4));
        let description = "Use it when runtime calls fail to get or set values";
        assert_eq!(parse(plex), (description.to_owned(), "Troubleshoot.\n"));
        assert_eq!(front_matter_name(plex).as_deref(), Some("plex"));

        let quotes = "put the description in quotes";
        let unquoted = format!("{quotes}: a value without them");
        let indent = "indent a continuation line, or put the description on one line";
        let inside = "put all of the description inside its quotes";
        let backslash = "\\U isn't an escape YAML reads: write \\\\ for a backslash in double \
                         quotes, or use single quotes";
        let cases = [
            (
                "description: Use it: when calls fail",
                format!("line 3: {unquoted} can't have \": \" in it"),
            ),
            (
                "description: Note:",
                format!("line 3: {unquoted} can't end a line with \":\""),
            ),
            (
                "description: Use it when\n  runtime: fails",
                format!("line 4: {unquoted} can't have \": \" in it"),
            ),
            (
                "description: \"Use it when\nmodel: m",
                "line 3: close the \" that starts the description".into(),
            ),
            (
                "description: 'Use it when",
                "line 3: close the ' that starts the description".into(),
            ),
            ("description: \"Use it\" when", format!("line 3: {inside}")),
            (
                "description: \"Use it\"\n  when",
                format!("line 4: {inside}"),
            ),
            (
                "description: \"Use it\nwhen it fails\"",
                format!("line 4: {indent}"),
            ),
            (
                "description: >\n  Use it\nwhen it fails",
                format!("line 5: {indent}"),
            ),
            (
                "description: |\n    Use it\n  when it fails",
                "line 5: indent each line of the description as much as its first line".into(),
            ),
            ("description: x\n  - y\n- z", format!("line 5: {indent}")),
            (
                "description: Use it when\n\tcalls fail",
                "line 4: indent with spaces, not tabs".into(),
            ),
            (
                "description: \"C:\\Users\\me\"",
                format!("line 3: {backslash}"),
            ),
            (
                "description: @mention",
                format!("line 3: {quotes}: a value can't start with @ without them"),
            ),
            (
                "description: %d of them",
                format!("line 3: {quotes}: a value can't start with % without them"),
            ),
            (
                "description: [WIP] Fix it",
                format!("line 3: {quotes}: a value that starts with [ ends at its ]"),
            ),
        ];
        for (lines, said) in cases {
            let text = format!("---\nname: x\n{lines}\n---\nBody\n");
            let error = front_matter_error(&text).map(|e| e.to_string());
            assert_eq!(error, Some(format!("description, {said}")), "{text:?}");
            assert_eq!(front_matter_name(&text).as_deref(), Some("x"), "{text:?}");
            assert_eq!(front_matter(&text).1, "Body\n", "{text:?}");
        }
        for (text, said) in [
            (
                "---\nname: x\nskills: [a, b\nmodel: m\n---\n",
                "skills, line 3: close the [ that starts the skills with ]",
            ),
            (
                "---\nname: x\nname: y\n---\n",
                "name, line 3: the name is given twice: keep one",
            ),
            (
                "---\nname: x\n\tmodel: m\n---\n",
                "model, line 3: indent with spaces, not tabs",
            ),
            (
                "---\nname: x\nmodel:m\n---\n",
                "model, line 3: put a space after the colon",
            ),
            (
                "---\nskills:\n  - a\noops\n---\n",
                "skills, line 4: write it as key: value, or indent it under the key it belongs to",
            ),
            (
                "---\nname: x\ndescription: y\nNo end.\n",
                "front matter, line 1: end the front matter with a line of ---",
            ),
        ] {
            let error = front_matter_error(text).map(|e| e.to_string());
            assert_eq!(error.as_deref(), Some(said), "{text:?}");
        }
        // What can be read of them.
        let wip = "---\nname: x\ndescription: [WIP] Fix it\n---\n";
        assert_eq!(parse(wip).0, "[WIP] Fix it");
        let labels = front_matter("---\npr_labels: windows, ci: slow\n---\n").0;
        assert_eq!(labels["pr_labels"], ["windows", "ci: slow"]);

        let valid = "---\n\
                     # a comment\n\
                     name: \"x-y\"\n\
                     description: 'It''s fine: really' # and a comment\n\
                     skills:\n\
                     - a\n\
                     - \"b\"\n\
                     tools: [Read, \"Grep\"]\n\
                     mcp-servers:\n  semgrep:\n    type: local\n    args: [--config, auto]\n  \
                     github: {url: x}\n\
                     metadata:\n  author: Someone\n  tags:\n    - one\n  summary: >\n    Folded\n    \
                     text\n\
                     allowed-tools: Read, Grep\n\
                     empty:\n\
                     flow: {a: 1, b: [2, 3]}\n\
                     multi: [\n  a,\n  b\n]\n\
                     tagged: !!str &anchor value\n\
                     items:\n  - name: one\n    value: 1\n  - name: two\n\
                     ? [a, complex key]\n\
                     : its value\n\
                     explicit:\n  ? a\n  : b\n\
                     ---\nBody\n";
        assert_eq!(front_matter_error(valid), None);
        let (fields, body) = front_matter(valid);
        assert_eq!(body, "Body\n");
        assert_eq!(fields["name"], ["x-y"]);
        assert_eq!(fields["description"], ["It's fine: really"]);
        assert_eq!(fields["skills"], ["a", "b"]);
        assert_eq!(fields["tools"], ["Read", "Grep"]);
        assert_eq!(fields["mcp-servers"], ["semgrep", "github"]);
        assert_eq!(fields["metadata"], ["author", "tags", "summary"]);
        assert_eq!(fields["flow"], ["a", "b"]);
        assert_eq!(fields["multi"], ["a", "b"]);
        assert_eq!(fields["tagged"], ["value"]);
        assert_eq!(fields["items"], ["name: one", "name: two"]);
        assert!(fields["empty"].is_empty());
        // Keys marked with `?` aren't read into.
        assert!(fields["explicit"].is_empty());
        assert_eq!(fields.len(), 13, "{fields:?}");
        // Nested deeper than front matter needs: read as far as MAX_DEPTH, never refused.
        let deep: String = (1..=1000)
            .map(|i| format!("{}a:\n", " ".repeat(i)))
            .collect();
        let deep = format!("---\nname: x\nnested:\n{deep}description: y\n---\nBody\n");
        assert_eq!(front_matter_error(&deep), None);
        assert_eq!(parse(&deep), ("y".to_owned(), "Body\n"));
        assert_eq!(front_matter(&deep).0["nested"], ["a"]);
        // Front matter that isn't a map has no keys, and isn't refused.
        let flow = "---\n{\"name\": \"x\", \"description\": \"y: z\"}\n---\nBody\n";
        assert_eq!(front_matter_error(flow), None);
        assert!(front_matter(flow).0.is_empty());
    }

    /// Saving a skill or an agent refuses front matter YAML can't read, saying where and what
    /// to do, and saves nothing (#2033). A skill saved with it before stays in the list, with
    /// what can be read and the error for its row, and in the prompts: its description whole,
    /// one item of their list, as is a multi-line one's that YAML reads.
    #[test]
    fn saving_refuses_front_matter_yaml_cant_read_and_the_list_flags_a_skill_saved_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let plex = "---\nname: plex\ndescription: Use it when runtime calls fail to get or\nset \
                    values\n---\nTroubleshoot.\n";
        let said =
            "description, line 4: indent a continuation line, or put the description on one line";
        assert_eq!(skills.add("plex", plex).unwrap_err().to_string(), said);
        assert!(skills.text("plex").is_err(), "nothing saved");
        assert_eq!(
            skills.add_agent("plex", plex).unwrap_err().to_string(),
            said
        );
        assert!(skills.agent("plex").is_err(), "nothing saved");

        let folded =
            "---\ndescription: >\n  Use it when runtime calls\n  fail to get values\n---\nDo it.";
        skills.add("folded", folded).unwrap();
        let agent = skills.add_agent("folded", folded).unwrap();
        assert_eq!(
            agent.description,
            "Use it when runtime calls fail to get values\n"
        );
        // Saved before saving refused it.
        std::fs::write(skills.dir().join("plex.md"), plex).unwrap();
        let listed = skills.list();
        let row = |name: &str| listed.iter().find(|s| s.name == name).unwrap();
        assert_eq!(row("plex").front_matter_error.as_deref(), Some(said));
        assert_eq!(
            row("plex").description,
            "Use it when runtime calls fail to get or set values"
        );
        assert_eq!(row("folded").front_matter_error, None);
        assert!(
            listed
                .iter()
                .all(|s| s.name == "plex" || s.front_matter_error.is_none())
        );
        let offered = crate::team::skills_text(&listed);
        for line in [
            "- plex: Use it when runtime calls fail to get or set values\n",
            "- folded: Use it when runtime calls fail to get values\n",
        ] {
            assert!(offered.contains(line), "{offered}");
        }
        let text = skills.instructions(&["plex".into()]).unwrap();
        assert_eq!(text, "\n### Skill: plex\nTroubleshoot.\n");
    }

    /// An alias (`*name`) reads as the value of the anchor before it (`&name`), as YAML reads
    /// it, and one YAML can't read is refused (#2033): a description that starts with
    /// Markdown's `*` or `**`, an alias with no anchor before it, or one with more after it on
    /// its line. Aliases copy at most as much as the front matter holds, then read as text.
    #[test]
    fn front_matter_reads_an_alias_as_its_anchors_value_and_refuses_one_yaml_cant_read() {
        let read = |lines: &str| {
            let text = format!("---\nname: &n x\n{lines}\n---\nBody\n");
            let error = front_matter_error(&text).map(|e| e.to_string());
            (error, parse(&text).0)
        };
        assert_eq!(read("description: *n # the name"), (None, "x".into()));
        let anchored = "skills:\n  - &s one\nmodel:\n  &m two\nmeta: !!str &d |\n  three\n";
        for (alias, value) in [("*s", "one"), ("*m", "two"), ("*d", "three\n")] {
            let lines = format!("{anchored}description: {alias}");
            assert_eq!(read(&lines), (None, value.into()), "{alias}");
        }

        let quotes = "put the description in quotes: a value can't start with * without them";
        for (lines, line) in [
            ("description: *Deprecated*: use the other one", 3),
            ("description: **Bold** first", 3),
            ("description: *n and more", 3),
            ("description: *m\nmodel: &m y", 3),
            ("model: y\ndescription: *", 4),
        ] {
            let (error, description) = read(lines);
            let said = format!("description, line {line}: {quotes}");
            assert_eq!(error, Some(said), "{lines}");
            let written = lines.lines().find_map(|l| l.strip_prefix("description: "));
            assert_eq!(Some(description.as_str()), written, "what can be read");
        }

        let big = "y".repeat(5000);
        let aliases: String = (0..4).map(|i| format!("k{i}: *b\n")).collect();
        let text = format!("---\nbig: &b {big}\n{aliases}---\n");
        assert_eq!(front_matter_error(&text), None);
        let fields = front_matter(&text).0;
        assert_eq!(fields["k0"], [big.as_str()]);
        assert_eq!(fields["k1"], ["*b"], "past the front matter's size");
    }

    /// A block keeps the spaces past its indentation on a line that has nothing else, as YAML
    /// does: a literal block keeps them, and in a folded one they keep the line breaks around
    /// them. An empty line before a block's first line with more spaces than it is refused,
    /// as YAML can't read it (#2033).
    #[test]
    fn a_block_keeps_spaces_past_its_indentation_and_refuses_an_empty_line_wider_than_its_first() {
        for (lines, whole) in [
            ("description: |\n  a\n   \n  b", "a\n \nb\n"),
            ("description: >\n  a\n   \n  b", "a\n \nb\n"),
            ("description: >\n  a\n  \n  b", "a\nb\n"),
            ("description: |-\n  a\n    ", "a\n  "),
            ("description: >+\n  a\n   \n \n", "a\n \n\n\n"),
            ("description: |2\n     \n  a", "   \na\n"),
            ("description: |\n  \n  a", "\na\n"),
        ] {
            let lf = format!("---\nname: x\n{lines}\nmodel: m\n---\nBody\n");
            let crlf = lf.replace('\n', "\r\n");
            for text in [lf, crlf] {
                assert_eq!(front_matter_error(&text), None, "{text:?}");
                assert_eq!(parse(&text).0, whole, "{text:?}");
            }
        }

        let wide = "---\nname: x\ndescription: >\n\n     \n  Use it\n---\nBody\n";
        let error = front_matter_error(wide).map(|e| e.to_string());
        let said = "description, line 5: remove the spaces on this empty line: it can't have more \
                    than the first line of the description";
        assert_eq!(error.as_deref(), Some(said));
        assert_eq!(parse(wide).0, "\n\nUse it\n", "what can be read");
    }
}
