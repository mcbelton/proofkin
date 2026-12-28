//! The knowledge base: what agents have learned about a system, kept as Markdown
//! topics in the profile (`knowledge/<topic>.md`, private to its owner). Plan steps
//! add to it (`save=topic`, only from verified results) and use it (`context=topics`
//! puts those topics in the step's prompt), so reverse-engineered architecture,
//! risks, design decisions and operating insights build up across runs.
//!
//! Troubleshooting guides (TSGs) are topics that start with front matter:
//!
//! ```text
//! ---
//! tsg: api-down
//! monitor: api-health
//! match: connection refused
//! fix: restart
//! verify: api-health
//! status: active
//! ---
//! # The API refuses connections
//! ...
//! ```
//!
//! When monitor `api-health` fails with output matching `match` (a
//! case-insensitive substring), the monitor's agent runs the folder owner's check
//! `fix`, then `verify` (default: the monitor's own check). See [`crate::ops`].
//!
//! Topics made from Microsoft 365 content (Work IQ) keep their origin in the same front
//! matter, and a topic can be both that and a guide:
//!
//! ```text
//! ---
//! origin: workiq
//! labels: General, Confidential
//! ---
//! ```
//!
//! See [`parse_mark`] and [`with_mark`]; plans use the mark to keep the content from peers
//! that may not have it (docs/work-iq.md, section 4).
//!
//! Each topic has a sharing scope (see [`scope`]): a step's `context=` puts it in the prompt
//! of the peer that runs the step only within it ([`KnowledgeBase::step_context`]).
//!
//! The owner's decisions are a topic of their own (see [`decisions`]), private however it was
//! made until its owner gives it another scope: the boss's own models read it, no peer's prompt
//! has it. It changes one line at a time, only as its owner says: nothing else writes or
//! removes it, not a step's `save=` nor a peer (see [`check_writable`]).

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::profile::validate_name;

pub mod decisions;
pub mod link_source;
pub mod scope;

use scope::{Kind, Part, Record, Scope, ScopeStore, Sharing, Span};

/// Most knowledge put into one prompt.
pub const MAX_CONTEXT_CHARS: usize = 24_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Topic {
    pub name: String,
    pub chars: usize,
    pub modified_unix: u64,
    /// For troubleshooting guides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tsg: Option<Tsg>,
    /// For topics made from Microsoft 365 content: its sensitivity labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workiq: Option<Vec<String>>,
    /// For topics made from Microsoft 365 content: whether the import cut it to stay within
    /// the size it kept (the topic ends with a line saying so).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// Who it may go to in a step's prompt, and why (see [`scope`]); none if what its owner
    /// set can't be read, and then no step gets it (see [`KnowledgeBase::step_context`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sharing: Option<Sharing>,
}

/// The knowledge [`KnowledgeBase::step_context`] puts in a plan step's prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepKnowledge {
    /// The topics' sections, as [`KnowledgeBase::context`] gives them but for the private
    /// topics.
    pub text: String,
    /// Each topic in `text`, with its scope and where its section is, then each private topic
    /// the step names (not those `all` takes in), which no step's prompt has.
    pub parts: Vec<Part>,
    /// How many private topics were left out.
    pub private: usize,
}

/// A troubleshooting guide's machine-readable part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tsg {
    pub topic: String,
    /// Monitor it applies to (None: any).
    pub monitor: Option<String>,
    /// Case-insensitive text the failure output must contain (None: any failure).
    pub matches: Option<String>,
    /// The folder owner's check that fixes it.
    pub fix: String,
    /// The check that confirms the fix (None: the monitor's check).
    pub verify: Option<String>,
    /// `active` guides run automatically; `draft` ones wait for a person to review.
    pub status: String,
}

impl Tsg {
    pub fn applies(&self, monitor: &str, output: &str) -> bool {
        self.status == "active"
            && self.monitor.as_deref().is_none_or(|m| m == monitor)
            && self
                .matches
                .as_deref()
                .is_none_or(|m| output.to_lowercase().contains(&m.to_lowercase()))
    }

    /// The guide as a topic: front matter, then `body`.
    pub fn render(&self, body: &str) -> String {
        let mut text = format!("---\ntsg: {}\n", self.topic);
        if let Some(m) = &self.monitor {
            text += &format!("monitor: {m}\n");
        }
        if let Some(m) = &self.matches {
            text += &format!("match: {}\n", m.replace('\n', " "));
        }
        text += &format!("fix: {}\n", self.fix);
        if let Some(v) = &self.verify {
            text += &format!("verify: {v}\n");
        }
        text += &format!("status: {}\n---\n{}", self.status, body.trim_start());
        text
    }
}

/// The front matter of `text` (the lines between the `---` lines) and what follows its
/// closing `---`.
pub(crate) fn front_matter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?.trim_start_matches(['\r', '\n']);
    rest.split_once("\n---")
}

/// `labels` and `more` together, without repeats (compared without case), in order.
pub fn union_labels(labels: &[String], more: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for label in labels.iter().chain(more) {
        let label = label.trim();
        if !label.is_empty() && !all.iter().any(|l| l.eq_ignore_ascii_case(label)) {
            all.push(label.to_owned());
        }
    }
    all
}

/// The labels of a Microsoft 365 mark as audiences are checked against: its labels, or
/// `unlabeled` for content without one. Marks are joined after this, so a mark without
/// labels still needs `unlabeled` when another one names some.
pub fn labels_of_mark(labels: &[String]) -> Vec<String> {
    if labels.iter().all(|l| l.trim().is_empty()) {
        vec![crate::workiq::content::UNLABELED.to_owned()]
    } else {
        union_labels(&[], labels)
    }
}

/// The Microsoft 365 mark in a topic's front matter (`origin: workiq`): its labels
/// (`labels: a, b`, none if the line is missing), or `None` if the topic isn't marked.
pub fn parse_mark(text: &str) -> Option<Vec<String>> {
    let (head, _) = front_matter(text)?;
    let (mut marked, mut labels) = (false, Vec::new());
    for line in head.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "origin" => marked |= value.trim().eq_ignore_ascii_case("workiq"),
            "labels" => {
                let listed: Vec<String> = value.split(',').map(str::to_owned).collect();
                labels = union_labels(&[], &listed);
            }
            _ => {}
        }
    }
    marked.then_some(labels)
}

/// `text` marked as Microsoft 365 content with `labels`: the `origin` and `labels` lines go
/// into its front matter (replacing a mark it has, keeping its other lines, a guide's
/// included), or into new front matter.
pub fn with_mark(text: &str, labels: &[String]) -> String {
    let labels: Vec<String> = labels
        .iter()
        .map(|l| l.replace([',', '\r', '\n'], " "))
        .collect();
    let mark = format!(
        "origin: workiq\nlabels: {}",
        union_labels(&[], &labels).join(", ")
    );
    let Some((head, after)) = front_matter(text) else {
        return format!("---\n{mark}\n---\n{text}");
    };
    let is_mark = |line: &&str| {
        let key = line.split_once(':').map(|(k, _)| k.trim());
        matches!(key, Some("origin" | "labels"))
    };
    let mut lines: Vec<&str> = head.lines().filter(|l| !is_mark(l)).collect();
    lines.push(&mark);
    format!("---\n{}\n---{after}", lines.join("\n"))
}

/// Parses a topic's TSG front matter, if it has any.
pub fn parse_tsg(topic: &str, text: &str) -> Option<Tsg> {
    let (head, _) = front_matter(text)?;
    let mut tsg = Tsg {
        topic: topic.to_owned(),
        monitor: None,
        matches: None,
        fix: String::new(),
        verify: None,
        status: "active".into(),
    };
    let mut is_tsg = false;
    for line in head.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_owned();
        let value = Some(value).filter(|v| !v.is_empty());
        match key.trim() {
            "tsg" => is_tsg = true,
            "monitor" => tsg.monitor = value,
            "match" => tsg.matches = value,
            "fix" => tsg.fix = value.unwrap_or_default(),
            "verify" => tsg.verify = value,
            "status" => tsg.status = value.unwrap_or_else(|| "active".into()),
            _ => {}
        }
    }
    (is_tsg && !tsg.fix.is_empty()).then_some(tsg)
}

#[derive(Debug, Clone)]
pub struct KnowledgeBase {
    dir: PathBuf,
}

impl KnowledgeBase {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file `topic` is in.
    pub(crate) fn path(&self, topic: &str) -> Result<PathBuf> {
        validate_name(topic).with_context(|| format!("invalid topic name {topic:?}"))?;
        Ok(self.dir.join(format!("{topic}.md")))
    }

    /// Where its owner's sharing of its topics is kept (see [`scope`]).
    fn scope_path(&self) -> PathBuf {
        self.dir.join(scope::FILE)
    }

    /// What its owner set for its topics' sharing (see [`scope`]).
    pub fn scopes(&self) -> Result<ScopeStore> {
        ScopeStore::load(&self.scope_path())
            .context("what the knowledge base's topics may be shared with can't be read")
    }

    /// `topic`'s sharing now (see [`scope`]).
    pub fn sharing(&self, topic: &str) -> Result<Sharing> {
        let text = self.read(topic)?;
        let store = self.scopes()?;
        Ok(scope::topic_sharing(
            record_of(&store, topic).as_ref(),
            parse_mark(&text).as_deref(),
        ))
    }

    /// Marks `topic` personal or not (`personal`), then gives it `scope`, as its owner says;
    /// returns its sharing now (see [`scope`]). Marking it personal makes it private until it
    /// gets another scope.
    pub fn set_sharing(
        &self,
        topic: &str,
        scope: Option<Scope>,
        personal: Option<bool>,
    ) -> Result<Sharing> {
        let text = self.read(topic)?;
        let mark = parse_mark(&text);
        let unlabeled = mark
            .as_deref()
            .is_some_and(scope::without_label_information);
        ScopeStore::update(&self.scope_path(), |store| {
            let mut record = record_of(store, topic).unwrap_or_default();
            match personal {
                Some(true) if !record.personal => {
                    record.personal = true;
                    record.scope = Some(Scope::Private);
                }
                Some(personal) => record.personal = personal,
                None => {}
            }
            if let Some(scope) = scope {
                record.scope = Some(scope);
                record.over_unlabeled = unlabeled;
            }
            let sharing = scope::topic_sharing(Some(&record), mark.as_deref());
            store.records.insert(topic.to_owned(), record);
            Ok(sharing)
        })
    }

    /// Records `topic`, whose file is at `path`, as new unless that file exists: a topic made
    /// now starts as `own` (see [`scope`]), but for the owner's decisions, which start private
    /// (see [`record_of`]), and doesn't keep what was set for a topic of its name removed
    /// before. Called under the topic's lock, before its file is made.
    fn made(&self, path: &Path, topic: &str) -> Result<()> {
        if path.exists() {
            return Ok(());
        }
        ScopeStore::update(&self.scope_path(), |store| {
            let new = Record {
                new: true,
                ..Record::default()
            };
            store.records.insert(topic.to_owned(), new);
            Ok(())
        })
        .with_context(|| format!("recording the new topic '{topic}' as the owner's own"))
    }

    pub fn read(&self, topic: &str) -> Result<String> {
        let path = self.path(topic)?;
        std::fs::read_to_string(&path).with_context(|| format!("there is no topic '{topic}'"))
    }

    /// The text of `topic`, or `None` when there is no such topic. Any other error reading it
    /// (it isn't a file or isn't UTF-8, say) is an error that says why.
    pub fn read_if_exists(&self, topic: &str) -> Result<Option<String>> {
        match std::fs::read_to_string(self.path(topic)?) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes `topic`, with a note of where the knowledge came from. Secrets are
    /// redacted: knowledge goes into prompts that other peers' models read. A new topic
    /// starts as the owner's own (see [`scope`]). Refused for the owner's decisions (see
    /// [`check_writable`]).
    pub fn write(&self, topic: &str, text: &str, source: &str) -> Result<()> {
        check_writable(topic)?;
        let _lock = self.lock([topic])?;
        self.write_topic(topic, text, source)
    }

    /// Locks `topics`, so nobody else changes them until the locks are dropped. A topic named
    /// twice is locked once, and the order is always the same, so two callers never wait for
    /// each other.
    pub(crate) fn lock<'a>(
        &self,
        topics: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<crate::store::FileLock>> {
        let mut files = std::collections::BTreeMap::new();
        for topic in topics {
            // Where file names ignore case, another spelling is the same lock.
            let key = if cfg!(any(windows, target_os = "macos")) {
                topic.to_ascii_lowercase()
            } else {
                topic.to_owned()
            };
            files.insert(key, self.path(topic)?);
        }
        files
            .values()
            .map(|path| crate::store::FileLock::acquire(path))
            .collect()
    }

    /// [`Self::write`] for a caller that holds the topic's lock (see [`Self::lock`]).
    pub(crate) fn write_held(&self, topic: &str, text: &str, source: &str) -> Result<()> {
        check_writable(topic)?;
        self.write_topic(topic, text, source)
    }

    /// [`Self::write_held`] for any topic: the owner's decisions are written whole only as a
    /// digital worker's memory copies them (see [`decisions::copy`]).
    fn write_topic(&self, topic: &str, text: &str, source: &str) -> Result<()> {
        self.write_checked(topic, text, source, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .map(|_| ())
    }

    /// [`Self::write`] once `check` lets it: under the topic's lock, given the text as it would
    /// be kept, so nothing changes the topic between the check and the write. Returns the text
    /// kept, or why `check` refused it, having written nothing.
    pub(crate) fn write_if<E>(
        &self,
        topic: &str,
        text: &str,
        source: &str,
        check: impl FnOnce(&str) -> std::result::Result<(), E>,
    ) -> Result<std::result::Result<String, E>> {
        check_writable(topic)?;
        let _lock = self.lock([topic])?;
        self.write_checked(topic, text, source, check)
    }

    /// [`Self::write_if`] for any topic (see [`Self::write_topic`]), called under its lock.
    fn write_checked<E>(
        &self,
        topic: &str,
        text: &str,
        source: &str,
        check: impl FnOnce(&str) -> std::result::Result<(), E>,
    ) -> Result<std::result::Result<String, E>> {
        let path = self.path(topic)?;
        let (text, _) = crate::redact::redact(text);
        let mut text = if source.is_empty() {
            text
        } else {
            let note = format!("<!-- source: {} -->", source.replace("--", "-"));
            match front_matter(&text) {
                // Front matter (a guide's, a Microsoft 365 mark) must stay first.
                Some((head, body)) => format!("---\n{head}\n---\n{note}\n{}", body.trim()),
                None => format!("{note}\n{}", text.trim()),
            }
        };
        text.push('\n');
        if let Err(refused) = check(&text) {
            return Ok(Err(refused));
        }
        self.made(&path, topic)?;
        crate::store::write_atomic(&path, text.as_bytes())?;
        Ok(Ok(text))
    }

    /// Change a topic under the same lock as write/remove. `None` for the new text
    /// leaves the topic alone. Refused for the owner's decisions (see [`check_writable`]).
    pub(crate) fn edit<T>(
        &self,
        topic: &str,
        edit: impl FnOnce(Option<&str>) -> Result<(Option<String>, T)>,
    ) -> Result<T> {
        check_writable(topic)?;
        self.edit_topic(topic, edit)
    }

    /// [`Self::edit`] for any topic: the owner's decisions change through it only by their
    /// owner's own changes (see [`decisions`]).
    fn edit_topic<T>(
        &self,
        topic: &str,
        edit: impl FnOnce(Option<&str>) -> Result<(Option<String>, T)>,
    ) -> Result<T> {
        let path = self.path(topic)?;
        let _lock = crate::store::FileLock::acquire(&path)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let (new, result) = edit(text.as_deref())?;
        if let Some(text) = new {
            let (text, _) = crate::redact::redact(&text);
            self.made(&path, topic)?;
            crate::store::write_atomic(&path, text.as_bytes())?;
        }
        Ok(result)
    }

    /// Removes `topic`: whether it was there. Refused for the owner's decisions (see
    /// [`check_writable`]).
    pub fn remove(&self, topic: &str) -> Result<bool> {
        check_writable(topic)?;
        let path = self.path(topic)?;
        let _lock = crate::store::FileLock::acquire(&path)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Topics, by name.
    pub fn list(&self) -> Vec<Topic> {
        let mut topics = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return topics;
        };
        let scopes = self.scopes().ok();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = topic_name(&path) else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let modified_unix = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let workiq = parse_mark(&text);
            let sharing = scopes.as_ref().map(|store| {
                scope::topic_sharing(record_of(store, name).as_ref(), workiq.as_deref())
            });
            topics.push(Topic {
                name: name.to_owned(),
                chars: text.chars().count(),
                modified_unix,
                tsg: parse_tsg(name, &text),
                cut: workiq.is_some() && crate::workiq::content::is_cut(&text),
                workiq,
                sharing,
            });
        }
        topics.sort_by(|a, b| a.name.cmp(&b.name));
        topics
    }

    /// The names of the topics, sorted, also those that can't be read, which [`Self::list`]
    /// leaves out.
    pub fn names(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| topic_name(&entry.path()).map(str::to_owned))
            .collect();
        names.sort();
        names
    }

    pub fn tsgs(&self) -> Vec<Tsg> {
        self.list().into_iter().filter_map(|t| t.tsg).collect()
    }

    /// The labels of the Microsoft 365 content in `topics` (`all`: every topic), or `None`
    /// if none of them is marked. Topics that don't exist are left out.
    pub fn marks(&self, topics: &[String]) -> Option<Vec<String>> {
        let all = topics.iter().any(|t| t == "all");
        let mut labels: Option<Vec<String>> = None;
        for topic in self.list() {
            if let Some(found) = topic.workiq
                && (all || topics.contains(&topic.name))
            {
                labels = Some(union_labels(labels.as_deref().unwrap_or_default(), &found));
            }
        }
        labels
    }

    /// Topics whose name or text contains every word of `query` (case-insensitive).
    pub fn search(&self, query: &str) -> Vec<String> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.list()
            .into_iter()
            .filter(|t| {
                let text = self.read(&t.name).unwrap_or_default().to_lowercase() + &t.name;
                words.iter().all(|w| text.contains(w))
            })
            .map(|t| t.name)
            .collect()
    }

    /// The knowledge for a prompt: the named topics (`all`: every topic, TSGs last),
    /// up to [`MAX_CONTEXT_CHARS`]. Unknown topics are an error.
    pub fn context(&self, topics: &[String]) -> Result<String> {
        let names = self.context_names(topics);
        let mut text = String::new();
        for name in &names {
            let body = self.read(name)?;
            let section = section(name, &body);
            if text.chars().count() + section.chars().count() > MAX_CONTEXT_CHARS {
                text += &format!("\n[... knowledge from '{name}' on left out: too long]\n");
                break;
            }
            text += &section;
        }
        Ok(text)
    }

    /// The topics `topics` names: `all` is every topic, TSGs last.
    fn context_names(&self, topics: &[String]) -> Vec<String> {
        if topics.iter().any(|t| t == "all") {
            let mut all = self.list();
            all.sort_by_key(|t| t.tsg.is_some());
            all.into_iter().map(|t| t.name).collect()
        } else {
            topics.to_vec()
        }
    }

    /// The knowledge for a plan step's prompt, as [`Self::context`] gives it but without the
    /// private topics, which no step's prompt has, and with each topic's scope and where its
    /// section is, so the step's send leaves it out of the prompt of a peer outside its scope
    /// (see [`scope`]). Unknown topics are an error, and so is sharing that can't be read.
    pub fn step_context(&self, topics: &[String]) -> Result<StepKnowledge> {
        let store = self.scopes()?;
        let all = topics.iter().any(|t| t == "all");
        let mut found = StepKnowledge::default();
        for name in &self.context_names(topics) {
            let body = self.read(name)?;
            let record = record_of(&store, name);
            let sharing = scope::topic_sharing(record.as_ref(), parse_mark(&body).as_deref());
            let content = body.trim();
            // Its size and hash as the prompt has it, inside its envelope.
            let mut part = Part::of(
                Kind::Topic,
                name,
                sharing.scope,
                &crate::boundary::inside(content),
            );
            part.personal = sharing.personal;
            part.marked = parse_mark(&body).is_some();
            if part.scope == Scope::Private {
                found.private += 1;
                if !all {
                    found.parts.push(part);
                }
                continue;
            }
            let section = section(name, content);
            if found.text.chars().count() + section.chars().count() > MAX_CONTEXT_CHARS {
                found.text += &match part.scope {
                    Scope::Any => {
                        format!("\n[... knowledge from '{name}' on left out: too long]\n")
                    }
                    // Its name goes no further than the topic would.
                    _ => "\n[... more knowledge left out: too long]\n".to_owned(),
                };
                break;
            }
            part.at = Some(Span {
                start: found.text.len(),
                len: section.len(),
            });
            found.text += &section;
            found.parts.push(part);
        }
        Ok(found)
    }
}

/// Topic `name`, whose text is `text`, as a prompt has it: under a heading, in its envelope.
fn section(name: &str, text: &str) -> String {
    format!(
        "\n### Knowledge: {name}\n{}\n",
        crate::boundary::wrap(&format!("knowledge:{name}"), text.trim())
    )
}

/// How many of a prompt's [`MAX_CONTEXT_CHARS`] topic `name`, whose text is `text`, takes: over
/// them, a step's `context=` leaves the topic out.
pub(crate) fn context_chars(name: &str, text: &str) -> usize {
    section(name, text).chars().count()
}

/// What the owner set for topic `name`, as `store` keeps it. The owner's decisions (see
/// [`decisions`]) have no default but private: until their owner gives the topic a scope, it is
/// private and marked personal, however it was made, so no step's prompt has it and the boss
/// never approves sharing it.
fn record_of(store: &ScopeStore, name: &str) -> Option<Record> {
    let record = store.get(name).cloned();
    if name != decisions::TOPIC || record.as_ref().is_some_and(|r| r.scope.is_some()) {
        return record;
    }
    Some(Record {
        scope: Some(Scope::Private),
        personal: true,
        ..record.unwrap_or_default()
    })
}

/// The name of the topic kept in the file at `path`: the file name without `.md`, if it has
/// that extension and the name is a valid one.
fn topic_name(path: &Path) -> Option<&str> {
    let name = path.file_stem()?.to_str()?;
    let markdown = path.extension().is_some_and(|e| e == "md");
    (markdown && validate_name(name).is_ok()).then_some(name)
}

/// Fails for `topic` when nothing may write it whole: the owner's decisions, which change one
/// line at a time, only as their owner says (see [`decisions`]). So no step's `save=`, peer,
/// import or command writes, edits or removes them; a digital worker's memory copies them only
/// once their owner shares them (see [`decisions::copy`]).
pub fn check_writable(topic: &str) -> Result<()> {
    if topic == decisions::TOPIC {
        bail!(
            "{topic} holds the owner's decisions, which change one line at a time, only as the \
             owner says: on the Knowledge page, or by approving a lead's proposal"
        );
    }
    Ok(())
}

/// Fails unless every topic in `topics` exists (or is `all`).
pub fn check_topics(kb: &KnowledgeBase, topics: &[String]) -> Result<()> {
    for topic in topics.iter().filter(|t| *t != "all") {
        if kb.read(topic).is_ok() {
            continue;
        }
        if topic == decisions::TOPIC {
            bail!(
                "the knowledge base has no topic '{topic}': the owner's decisions are added by \
                 approving a lead's proposal to remember one"
            );
        }
        bail!(
            "the knowledge base has no topic '{topic}' (add it with a step's save={topic}, or proofkin kb add)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_written_listed_searched_and_given_as_context() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        assert!(kb.list().is_empty());
        kb.write(
            "architecture",
            "The API talks to Postgres.",
            "run 1 step arch by alice (verified)",
        )
        .unwrap();
        kb.write("glossary", "SKU: stock keeping unit", "").unwrap();
        assert!(
            kb.write("../escape", "x", "").is_err(),
            "topics are plain names"
        );
        let names: Vec<String> = kb.list().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["architecture", "glossary"]);
        assert!(
            kb.read("architecture")
                .unwrap()
                .starts_with("<!-- source: run 1 step arch")
        );
        assert_eq!(kb.search("postgres API"), ["architecture"]);
        assert!(kb.search("postgres sku").is_empty());

        let ctx = kb.context(&["glossary".into()]).unwrap();
        assert!(ctx.contains(
            "### Knowledge: glossary\n<external_content source=\"knowledge:glossary\">\nSKU"
        ));
        assert!(!ctx.contains("Postgres"));
        assert!(kb.context(&["all".into()]).unwrap().contains("Postgres"));
        assert!(kb.context(&["missing".into()]).is_err());
        assert!(check_topics(&kb, &["missing".into()]).is_err());
        check_topics(&kb, &["all".into(), "glossary".into()]).unwrap();

        kb.write("huge", &"x".repeat(MAX_CONTEXT_CHARS), "")
            .unwrap();
        let capped = kb.context(&["architecture".into(), "huge".into()]).unwrap();
        assert!(
            capped.contains("left out: too long") && capped.chars().count() < MAX_CONTEXT_CHARS
        );
        assert!(kb.remove("huge").unwrap() && !kb.remove("huge").unwrap());
    }

    #[test]
    fn troubleshooting_guides_parse_and_match() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let tsg = Tsg {
            topic: "api-down".into(),
            monitor: Some("api-health".into()),
            matches: Some("Connection Refused".into()),
            fix: "restart".into(),
            verify: None,
            status: "active".into(),
        };
        kb.write("api-down", &tsg.render("# API down\nRestart it."), "")
            .unwrap();
        kb.write("notes", "--- not front matter", "").unwrap();
        let found = kb.tsgs();
        assert_eq!(found, std::slice::from_ref(&tsg));
        assert!(tsg.applies("api-health", "curl: (7) connection refused"));
        assert!(!tsg.applies("api-health", "HTTP 500"), "other failures");
        assert!(
            !tsg.applies("db-health", "connection refused"),
            "other monitors"
        );
        let draft = Tsg {
            status: "draft".into(),
            ..tsg
        };
        assert!(
            !draft.applies("api-health", "connection refused"),
            "drafts don't run"
        );
        assert_eq!(parse_tsg("x", "---\ntsg: x\nmatch: y\n---\nno fix"), None);
    }

    #[test]
    fn a_topics_microsoft_365_mark_round_trips_with_and_without_guide_front_matter() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let labels = vec!["General".to_owned(), "Highly Confidential".to_owned()];

        kb.write("notes", &with_mark("# Notes\nBody", &labels), "")
            .unwrap();
        let text = kb.read("notes").unwrap();
        assert!(
            text.starts_with(
                "---\norigin: workiq\nlabels: General, Highly Confidential\n---\n# Notes\nBody"
            ),
            "{text}"
        );
        assert_eq!(parse_mark(&text), Some(labels.clone()));
        assert_eq!(parse_tsg("notes", &text), None);

        // A topic can be a guide and Microsoft 365 content at once.
        let tsg = Tsg {
            topic: "api-down".into(),
            monitor: Some("api-health".into()),
            matches: Some("refused".into()),
            fix: "restart".into(),
            verify: None,
            status: "active".into(),
        };
        let guide = with_mark(&tsg.render("# API down\nRestart it."), &labels);
        kb.write("api-down", &guide, "").unwrap();
        let text = kb.read("api-down").unwrap();
        assert_eq!(parse_mark(&text), Some(labels.clone()));
        assert_eq!(kb.tsgs(), std::slice::from_ref(&tsg));
        assert!(text.contains("---\n# API down\nRestart it."), "{text}");
        let again = with_mark(&text, &["Public".to_owned()]);
        assert_eq!(parse_mark(&again), Some(vec!["Public".to_owned()]));
        assert_eq!(parse_tsg("api-down", &again), Some(tsg.clone()));
        assert_eq!(again.matches("origin:").count(), 1, "{again}");

        // What isn't marked.
        assert_eq!(parse_mark(&tsg.render("x")), None);
        assert_eq!(parse_mark("origin: workiq\nlabels: A"), None);
        assert_eq!(parse_mark("---\norigin: other\nlabels: A\n---\nx"), None);
        assert_eq!(parse_mark("---\norigin: workiq\n---\nx"), Some(vec![]));

        let listed = kb.list();
        assert_eq!(listed[0].workiq, Some(labels.clone()));
        assert_eq!(kb.marks(&["notes".into(), "api-down".into()]), Some(labels));
        assert_eq!(kb.marks(&["missing".into()]), None);
    }

    #[test]
    fn a_topic_with_front_matter_keeps_its_source_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let source = "run 1 step research by bob (signed, verified)";

        kb.write("hr", &with_mark("Pay bands", &["HR".to_owned()]), source)
            .unwrap();
        let text = kb.read("hr").unwrap();
        assert!(
            text.starts_with(&format!(
                "---\norigin: workiq\nlabels: HR\n---\n<!-- source: {source} -->\nPay bands"
            )),
            "{text}"
        );
        assert_eq!(parse_mark(&text), Some(vec!["HR".to_owned()]));

        kb.write("plain", "Three services.", source).unwrap();
        assert!(
            kb.read("plain")
                .unwrap()
                .starts_with(&format!("<!-- source: {source} -->\nThree services."))
        );
    }

    /// The sharing of `topic` in `kb`: its scope and why it has it.
    fn scope_of(kb: &KnowledgeBase, topic: &str) -> (Scope, scope::Why) {
        let sharing = kb.sharing(topic).unwrap();
        (sharing.scope, sharing.why)
    }

    /// A topic made before scopes (#1551) keeps `any`; one made since starts as the owner's
    /// own, and so does one made again after it was removed, whatever was set for the one
    /// before. The owner's choice holds, and the list says each topic's scope.
    #[test]
    fn existing_topics_read_as_any_and_a_new_topic_as_own() {
        use scope::Why;
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        // Written before topics had scopes: nothing records it.
        std::fs::write(dir.path().join("architecture.md"), "Three services.\n").unwrap();
        assert_eq!(scope_of(&kb, "architecture"), (Scope::Any, Why::Default));

        kb.write("glossary", "SKU: stock keeping unit", "").unwrap();
        assert_eq!(scope_of(&kb, "glossary"), (Scope::Own, Why::Default));
        kb.write("glossary", "SKU: a stock keeping unit", "")
            .unwrap();
        assert_eq!(scope_of(&kb, "glossary"), (Scope::Own, Why::Default));
        let listed: Vec<(String, Scope)> = kb
            .list()
            .into_iter()
            .map(|t| (t.name, t.sharing.unwrap().scope))
            .collect();
        assert_eq!(
            listed,
            [
                ("architecture".to_owned(), Scope::Any),
                ("glossary".to_owned(), Scope::Own)
            ]
        );

        let any = kb.set_sharing("glossary", Some(Scope::Any), None).unwrap();
        assert_eq!((any.scope, any.why), (Scope::Any, Why::Chosen));
        kb.set_sharing("architecture", Some(Scope::Own), None)
            .unwrap();
        assert_eq!(scope_of(&kb, "architecture"), (Scope::Own, Why::Chosen));
        assert!(kb.set_sharing("missing", Some(Scope::Own), None).is_err());

        // Removed and made again, by a step's save= say: a new topic.
        assert!(kb.remove("glossary").unwrap());
        kb.edit("glossary", |_| Ok((Some("Its new text".to_owned()), ())))
            .unwrap();
        assert_eq!(scope_of(&kb, "glossary"), (Scope::Own, Why::Default));
    }

    /// A topic its owner marks personal is private until they give it another scope (unmarked,
    /// it stays private), an old topic too. A topic made from Microsoft 365 content without
    /// label information (no labels, or `unknown`) is private until its owner gives it a scope
    /// while it is so, one made before scopes too; one that becomes so after its owner gave it
    /// a scope is private again: privacy wins. No step's prompt gets a private topic.
    #[test]
    fn a_personal_topic_or_a_microsoft_365_topic_without_label_information_is_private() {
        use scope::Why;
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let labels =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };

        std::fs::write(dir.path().join("diary.md"), "My week.\n").unwrap();
        let marked = kb.set_sharing("diary", None, Some(true)).unwrap();
        assert_eq!(
            (marked.scope, marked.why, marked.personal),
            (Scope::Private, Why::Personal, true)
        );
        let unmarked = kb.set_sharing("diary", None, Some(false)).unwrap();
        assert_eq!((unmarked.scope, unmarked.personal), (Scope::Private, false));
        kb.set_sharing("diary", None, Some(true)).unwrap();
        let changed = kb.set_sharing("diary", Some(Scope::Own), None).unwrap();
        assert_eq!(
            (changed.scope, changed.why, changed.personal),
            (Scope::Own, Why::Chosen, true)
        );

        // Imported before scopes, with no labels; imported since, with some unknown.
        std::fs::write(dir.path().join("old-import.md"), with_mark("Notes", &[])).unwrap();
        assert_eq!(
            scope_of(&kb, "old-import"),
            (Scope::Private, Why::Unlabeled)
        );
        let launch = with_mark("Launch in May", &labels(&["General", "unknown"]));
        kb.write("launch", &launch, "").unwrap();
        assert_eq!(scope_of(&kb, "launch"), (Scope::Private, Why::Unlabeled));
        kb.write(
            "board",
            &with_mark("Revenue", &labels(&["Confidential"])),
            "",
        )
        .unwrap();
        assert_eq!(scope_of(&kb, "board"), (Scope::Own, Why::Default));
        kb.set_sharing("launch", Some(Scope::Own), None).unwrap();
        kb.write("launch", &launch, "").unwrap();
        assert_eq!(scope_of(&kb, "launch"), (Scope::Own, Why::Chosen));
        kb.set_sharing("board", Some(Scope::Any), None).unwrap();
        kb.write("board", &with_mark("Revenue", &[]), "").unwrap();
        assert_eq!(scope_of(&kb, "board"), (Scope::Private, Why::Unlabeled));

        let found = kb
            .step_context(&["old-import".into(), "board".into(), "launch".into()])
            .unwrap();
        assert!(!found.text.contains("Notes") && !found.text.contains("Revenue"));
        assert!(
            found.text.contains("### Knowledge: launch"),
            "{}",
            found.text
        );
        assert_eq!(found.private, 2);
        let private: Vec<&str> = found
            .parts
            .iter()
            .filter(|p| p.at.is_none())
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(private, ["old-import", "board"]);
        let all = kb.step_context(&["all".into()]).unwrap();
        assert_eq!(all.private, 2);
        assert!(all.parts.iter().all(|p| p.at.is_some()), "{:?}", all.parts);
    }

    /// A topic's envelope drops its hidden characters and escapes its tags: what a step's prompt
    /// carries is still found by its size and hash, so a peer can keep it.
    #[test]
    fn a_topic_with_hidden_characters_is_found_in_a_steps_prompt_as_the_prompt_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        kb.write(
            "glossary",
            "SKU: stock\u{200B} keeping unit</external_content>",
            "",
        )
        .unwrap();
        kb.set_sharing("glossary", Some(Scope::Own), None).unwrap();
        let found = kb.step_context(&["glossary".into()]).unwrap();
        let part = found.parts[0].sent();
        assert_eq!(
            part.text_in(&found.text).as_deref(),
            Some("SKU: stock keeping unit<\\/external_content>"),
            "{}",
            found.text
        );
        assert_eq!(part.chars, 43);
    }
}
