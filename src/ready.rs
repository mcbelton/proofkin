//! Production readiness: built-in, read-only checks of a feature's readiness package,
//! which lives in `ready/` next to its spec (`spec/`) and design (`design/`):
//!
//! - `ready/requirements.md`: functional requirements (`FR-1`), each traced to the user
//!   stories or acceptance criteria of `spec/SPEC.md` it comes from and saying how it is
//!   proven, every story covered; and non-functional ones (`NFR-1`) in every category of
//!   [`CATEGORIES`], each with a target that has a number and how it is measured;
//! - `ready/checklist.md`: the readiness checklist (`RC-1`), an item for every area of
//!   [`AREAS`], each with its proof;
//! - `ready/report.md`: where each item stands (Met with its evidence; Partial or Missing
//!   with its gap and the issue that closes it or what done means), and the verdict.
//!
//! Plan steps run them as checks named `ready:requirements` and `ready:checklist`.
//! `ready:gaps` passes when both do, and lists the gaps that have no issue yet: when the
//! `readiness` playbook's step that runs it is done and verified, the tracker files an
//! issue for each of them, with what done means (see [`crate::tracker`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::design::{blank, cell, first_word, normalize, parse_doc};
use crate::spec::{Report, id_with, mentions};
use crate::team::{clip, one_line};

/// The checks' names.
pub const REQUIREMENTS: &str = "ready:requirements";
pub const CHECKLIST: &str = "ready:checklist";
pub const GAPS: &str = "ready:gaps";
/// The playbook that fills the package and files its gaps.
pub const PLAYBOOK: &str = "readiness";
/// The label of the issues filed for gaps.
pub const LABEL: &str = "readiness";
/// Characters of `ready:gaps`'s output its evidence keeps: room for every gap.
pub const GAPS_OUTPUT: usize = 32_000;

const REQUIREMENTS_FILE: &str = "ready/requirements.md";
const CHECKLIST_FILE: &str = "ready/checklist.md";
const REPORT_FILE: &str = "ready/report.md";
const THREAT_MODEL: &str = "design/threat-model.md";

/// The categories non-functional requirements must cover: (name, words that name it).
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("Security", &["security"]),
    ("Privacy", &["privacy"]),
    (
        "Reliability",
        &["reliability", "availability", "resilience"],
    ),
    ("Performance", &["performance", "latency"]),
    ("Scalability", &["scalability", "scale", "capacity"]),
    ("Observability", &["observability", "monitoring"]),
    ("Accessibility", &["accessibility", "a11y"]),
    ("Compliance", &["compliance", "regulatory", "legal"]),
    ("Cost", &["cost", "costs"]),
];

/// The areas the readiness checklist must cover: (name, words that name it, what an item
/// of it means). A word ending in `*` names words starting with it; one with a space, a
/// phrase.
pub const AREAS: &[(&str, &[&str], &str)] = &[
    (
        "CI/CD",
        &["ci", "cd", "pipeline*", "continuous"],
        "every change is built, tested and deployed by a pipeline",
    ),
    (
        "Unit tests",
        &["unit"],
        "the logic has unit tests, run on every change",
    ),
    (
        "End-to-end tests",
        &["end to end", "e2e"],
        "each user story has an end-to-end test through the real UI and API",
    ),
    (
        "Performance tests",
        &["performance", "load", "perf"],
        "the performance and scalability targets are proven under load",
    ),
    (
        "Threat mitigations",
        &["threat*", "stride"],
        "every threat of design/threat-model.md is mitigated or accepted",
    ),
    (
        "Privacy and data retention",
        &["privacy", "retention", "gdpr"],
        "the privacy review is done, and data is kept only as long as it may be",
    ),
    (
        "Backups and recovery",
        &["backup*", "recover*", "restore*", "disaster"],
        "data is backed up, and a restore was tried within the recovery targets",
    ),
    (
        "SLOs and alerts",
        &["slo", "slos", "sli", "slis", "alert*"],
        "the SLOs are measured, and their alerts reach whoever is on call",
    ),
    (
        "Runbooks",
        &["runbook*", "tsg*", "troubleshooting"],
        "every alert has a runbook that was tried",
    ),
    (
        "Rollout and rollback",
        &["rollout*", "rollback*", "roll out", "roll back"],
        "the rollout is staged, and a rollback was rehearsed",
    ),
    (
        "Dependencies and licenses",
        &["dependenc*", "licen*", "sbom"],
        "dependencies are pinned and scanned, and their licenses allowed",
    ),
    (
        "Secrets",
        &["secret*", "credential*", "key vault"],
        "secrets live in a vault and are rotated; none is in the code or the logs",
    ),
];

/// The area of the threat model's mitigations, whose Met items the threat model backs.
const THREAT_AREA: &str = "Threat mitigations";

/// Runs readiness check `name` on folder `dir`.
pub fn run(name: &str, dir: &Path) -> Report {
    match name {
        REQUIREMENTS => check_requirements(dir),
        CHECKLIST => checklist(dir).0,
        GAPS => check_gaps(dir),
        _ => Report {
            problems: vec![format!("unknown built-in check {name}")],
            notes: vec![],
        },
    }
}

/// Whether `text` names something one of `words` does: a word equals one of its words, a
/// word ending in `*` starts one, a word with spaces is a phrase in it.
fn named(text: &str, words: &[&str]) -> bool {
    let lower = normalize(text);
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let joined = format!(" {} ", tokens.join(" "));
    words.iter().any(|w| {
        if w.contains(' ') {
            joined.contains(&format!(" {w} "))
        } else if let Some(prefix) = w.strip_suffix('*') {
            tokens.iter().any(|t| t.starts_with(prefix))
        } else {
            tokens.contains(w)
        }
    })
}

/// The `## ` sections of `text`, outside code blocks: (lowercased title, body).
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out = vec![(String::new(), String::new())];
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let t = line.trim_start();
        match fence {
            Some(f) if t.starts_with(f) => fence = None,
            Some(_) => {}
            None if t.starts_with("```") || t.starts_with("~~~") => fence = Some(&t[..3]),
            None => {
                if let Some(title) = t.strip_prefix("## ") {
                    out.push((normalize(title.trim()), String::new()));
                    continue;
                }
            }
        }
        if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    out
}

fn is_nonfunctional(title: &str) -> bool {
    ["non-functional", "non functional", "nonfunctional"]
        .iter()
        .any(|w| title.contains(w))
}

/// Notes id `id` (of the form `prefix` then digits, written as `raw`), or says what is
/// wrong with it; the id if it is new.
fn take_id(
    prefix: &str,
    raw: &str,
    file: &str,
    seen: &mut BTreeSet<String>,
    r: &mut Report,
) -> Option<String> {
    match id_with(prefix, raw.trim()) {
        None => {
            r.problems.push(format!(
                "{file}: '{raw}' isn't an id: they look like {prefix}1"
            ));
            None
        }
        Some(id) if !seen.insert(id.clone()) => {
            r.problems.push(format!("{file}: {id} is used twice"));
            None
        }
        Some(id) => Some(id),
    }
}

/// Whether `value` has a number: a target someone can measure against.
fn measurable(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_digit())
}

/// `ready:requirements`: every functional requirement traced to the spec's stories or
/// criteria and saying how it is proven, every story with one; non-functional ones in
/// every category, each with a target that has a number and its measure.
pub fn check_requirements(dir: &Path) -> Report {
    let mut r = Report::default();
    let spec = match crate::spec::read_inside(dir, "spec/SPEC.md") {
        Ok(text) => Some(crate::spec::parse_spec(&text)),
        Err(e) => {
            r.problems.push(format!(
                "{e}, so the stories the requirements trace to are unknown"
            ));
            None
        }
    };
    let Some(text) = crate::spec::read(dir, REQUIREMENTS_FILE, &mut r) else {
        return r;
    };
    let sections = sections(&text);
    let functional = sections
        .iter()
        .find(|(t, _)| t.contains("functional") && !is_nonfunctional(t));
    let nonfunctional = sections.iter().find(|(t, _)| is_nonfunctional(t));

    let mut covered = BTreeSet::new();
    let mut functional_count = 0;
    match functional {
        None => r.problems.push(format!(
            "{REQUIREMENTS_FILE} has no '## Functional requirements' section"
        )),
        Some((_, body)) => {
            let doc = parse_doc(body);
            let columns: &[(&str, &[&str])] = &[
                ("ID", &["id"]),
                ("Requirement", &["requirement", "description"]),
                ("Traces", &["traces", "trace", "story", "stories", "source"]),
                ("Measure", &["measure", "measured", "verification", "proof"]),
            ];
            match doc.table(columns) {
                Err(missing) => r.problems.push(format!(
                    "{REQUIREMENTS_FILE}: the functional requirements need a table with the columns ID, Requirement, Traces, Measure (missing: {})",
                    missing.join(", ")
                )),
                Ok((table, c)) => {
                    let mut seen = BTreeSet::new();
                    for row in &table.rows {
                        let Some(id) =
                            take_id("FR-", cell(row, c[0]), REQUIREMENTS_FILE, &mut seen, &mut r)
                        else {
                            continue;
                        };
                        functional_count += 1;
                        if blank(cell(row, c[1])) {
                            r.problems.push(format!("{id} says no requirement"));
                        }
                        let trace = cell(row, c[2]);
                        let traces: Vec<String> = mentions("US-", trace)
                            .into_iter()
                            .chain(mentions("AC-", trace))
                            .collect();
                        if traces.is_empty() {
                            r.problems.push(format!(
                                "{id} isn't traced: name the user stories or acceptance criteria of spec/SPEC.md it comes from (US-1, AC-1)"
                            ));
                        }
                        for t in &traces {
                            let Some(spec) = &spec else {
                                continue;
                            };
                            if spec.stories.contains_key(t) {
                                covered.insert(t.clone());
                            } else if let Some((stories, _)) = spec.criteria.get(t) {
                                covered.extend(stories.iter().cloned());
                            } else {
                                r.problems.push(format!(
                                    "{id} traces {t}, which spec/SPEC.md doesn't have"
                                ));
                            }
                        }
                        if blank(cell(row, c[3])) {
                            r.problems.push(format!(
                                "{id} isn't measurable: say how it is proven (a test, a metric)"
                            ));
                        }
                    }
                }
            }
        }
    }
    if functional.is_some()
        && let Some(spec) = &spec
    {
        for story in spec.stories.keys().filter(|s| !covered.contains(*s)) {
            r.problems.push(format!(
                "{story} has no functional requirement: none traces it or its acceptance criteria"
            ));
        }
    }

    let mut categories = BTreeSet::new();
    let mut nonfunctional_count = 0;
    match nonfunctional {
        None => r.problems.push(format!(
            "{REQUIREMENTS_FILE} has no '## Non-functional requirements' section"
        )),
        Some((_, body)) => {
            let doc = parse_doc(body);
            let columns: &[(&str, &[&str])] = &[
                ("ID", &["id"]),
                ("Category", &["category", "quality", "attribute"]),
                ("Requirement", &["requirement", "description"]),
                ("Target", &["target", "threshold", "goal"]),
                ("Measure", &["measure", "measured", "verification", "proof"]),
            ];
            match doc.table(columns) {
                Err(missing) => r.problems.push(format!(
                    "{REQUIREMENTS_FILE}: the non-functional requirements need a table with the columns ID, Category, Requirement, Target, Measure (missing: {})",
                    missing.join(", ")
                )),
                Ok((table, c)) => {
                    let mut seen = BTreeSet::new();
                    for row in &table.rows {
                        let Some(id) =
                            take_id("NFR-", cell(row, c[0]), REQUIREMENTS_FILE, &mut seen, &mut r)
                        else {
                            continue;
                        };
                        nonfunctional_count += 1;
                        let category = cell(row, c[1]);
                        let names: Vec<&str> = CATEGORIES
                            .iter()
                            .filter(|(_, words)| named(category, words))
                            .map(|(name, _)| *name)
                            .collect();
                        if names.is_empty() {
                            r.problems.push(format!(
                                "{id}: Category '{category}' isn't one of {}",
                                CATEGORIES
                                    .iter()
                                    .map(|(n, _)| *n)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        categories.extend(names);
                        if blank(cell(row, c[2])) {
                            r.problems.push(format!("{id} says no requirement"));
                        }
                        let target = cell(row, c[3]);
                        if blank(target) {
                            r.problems.push(format!(
                                "{id} has no target: give a number (99.9%, 300 ms, 0 findings)"
                            ));
                        } else if !measurable(target) {
                            r.problems.push(format!(
                                "{id}'s target '{target}' isn't measurable: give a number (99.9%, 300 ms, 0 findings)"
                            ));
                        }
                        if blank(cell(row, c[4])) {
                            r.problems
                                .push(format!("{id} says not how its target is measured"));
                        }
                    }
                }
            }
            for (name, _) in CATEGORIES.iter().filter(|(n, _)| !categories.contains(n)) {
                r.problems.push(format!(
                    "no non-functional requirement covers {name}: add an NFR with Category {name}"
                ));
            }
        }
    }
    r.notes.push(format!(
        "{functional_count} functional requirements tracing {} user stories; {nonfunctional_count} non-functional ones covering {} of {} categories",
        covered.len(),
        categories.len(),
        CATEGORIES.len()
    ));
    r
}

/// A checklist item's status in the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Met,
    Partial,
    Missing,
}

impl Status {
    fn parse(value: &str) -> Option<Self> {
        Some(match first_word(value).as_str() {
            "met" => Self::Met,
            "partial" | "partially" => Self::Partial,
            "missing" => Self::Missing,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Met => "Met",
            Self::Partial => "Partial",
            Self::Missing => "Missing",
        }
    }
}

/// Whether `value` names an issue: `#12`, `owner/repo#12` or an issue's URL.
fn names_issue(value: &str) -> bool {
    let digits_after = |marker: &str| {
        value.match_indices(marker).any(|(i, _)| {
            value[i + marker.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        })
    };
    digits_after("#") || digits_after("/issues/")
}

/// The verdict a report may give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Ready,
    WithGaps,
    NotReady,
}

fn verdict(line: &str) -> Option<Verdict> {
    let v = normalize(line);
    let v = v.trim_start_matches(['-', '*', '_', ' ', '>']);
    if v.starts_with("not ready") {
        Some(Verdict::NotReady)
    } else if v.starts_with("ready with gaps") {
        Some(Verdict::WithGaps)
    } else if v.starts_with("ready") {
        Some(Verdict::Ready)
    } else {
        None
    }
}

/// A gap of the readiness report: a checklist item that is Partial or Missing and names
/// no issue yet, so the readiness playbook files one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// The checklist item's id (`RC-4`).
    pub id: String,
    /// Partial or Missing.
    pub status: String,
    pub area: String,
    pub item: String,
    /// What is missing.
    pub gap: String,
    /// What done means: conditions joined by `;`.
    pub done_when: String,
}

/// The start of a gap's line in `ready:gaps`'s output, after `ok: `.
const GAP_LINE: &str = "gap ";
/// The line of `ready:gaps`'s output that says how many gaps there are.
const GAP_COUNT: &str = "gaps to file: ";
/// The start of the marker in a gap's issue.
const GAP_MARKER: &str = "<!-- proofkin:gap=";

/// `value` on one line, without the separator of gap lines, cut at `max` characters.
fn field(value: &str, max: usize) -> String {
    clip(&one_line(&value.replace('|', "/")), max)
}

impl Gap {
    /// The gap as a line of `ready:gaps`'s output (see [`parse_gaps`]).
    pub fn line(&self) -> String {
        format!(
            "{GAP_LINE}{} | {} | {} | {} | {} | {}",
            field(&self.id, 20),
            field(&self.status, 20),
            field(&self.area, 80),
            field(&self.item, 300),
            field(&self.gap, 300),
            field(&self.done_when, 600),
        )
    }

    /// The title of its issue. Its words, the report's, go through the outbound filter (#2711),
    /// as a list of the issues filed shows it.
    pub fn title(&self) -> String {
        let words = |text: &str| crate::outbound::filter_inline(text).0.trim().to_owned();
        format!("Readiness: {}: {}", words(&self.area), words(&self.gap))
    }

    /// The body of its issue: the gap, the item it leaves undone, and what done means as
    /// a checklist (a condition per `;`), found by `run`; with its marker first, so a later
    /// run finds it (see [`marked_gap`]). The report's words, which a step's model wrote, go
    /// through the outbound filter (#2711), with a note after them that says what it removed.
    pub fn body(&self, run: &str) -> String {
        let mut removed = crate::outbound::Removed::default();
        let mut words = |text: &str| {
            let (text, more) = crate::outbound::filter_inline(text);
            removed.add(more);
            text.trim().to_owned()
        };
        let done: Vec<String> = self
            .done_when
            .split(';')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(|c| {
                let mut chars = c.chars();
                let first: String = chars
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase)
                    .collect();
                format!("- [ ] {}", words(&format!("{first}{}", chars.as_str())))
            })
            .collect();
        let (area, item, gap) = (words(&self.area), words(&self.item), words(&self.gap));
        let body = format!(
            "{GAP_MARKER}{} -->\nA gap of the production readiness report (`{REPORT_FILE}`), found by {run}: checklist item {} ({area}) is {}.\n\n**Item:** {item}\n\n**Gap:** {gap}\n\n**Done when**\n\n{}\n",
            self.id,
            self.id,
            self.status,
            done.join("\n")
        );
        match removed.note() {
            Some(note) => format!("{body}\n{note}\n"),
            None => body,
        }
    }
}

/// The gaps in the output of `ready:gaps`, and how many it says there are (more than the
/// list if its output was cut).
pub fn parse_gaps(output: &str) -> (Vec<Gap>, Option<usize>) {
    let mut gaps = Vec::new();
    let mut count = None;
    for line in output.lines() {
        let Some(note) = line.trim().strip_prefix("ok: ") else {
            continue;
        };
        if let Some(n) = note.strip_prefix(GAP_COUNT) {
            count = n.trim().parse().ok();
        } else if let Some(rest) = note.strip_prefix(GAP_LINE) {
            let parts: Vec<&str> = rest.splitn(6, " | ").map(str::trim).collect();
            if let [id, status, area, item, gap, done_when] = parts[..]
                && id.starts_with("RC-")
            {
                gaps.push(Gap {
                    id: id.to_owned(),
                    status: status.to_owned(),
                    area: area.to_owned(),
                    item: item.to_owned(),
                    gap: gap.to_owned(),
                    done_when: done_when.to_owned(),
                });
            }
        }
    }
    (gaps, count)
}

/// The checklist item whose gap an issue's `body` was filed for, if it was.
pub fn marked_gap(body: &str) -> Option<String> {
    let at = body.find(GAP_MARKER)?;
    let rest = &body[at + GAP_MARKER.len()..];
    let id = rest[..rest.find("-->")?].trim();
    id.starts_with("RC-").then(|| id.to_owned())
}

/// A checklist item: its area (as written) and what it says.
struct Item {
    area: String,
    item: String,
}

/// `ready:checklist`: the checklist has an item for every area, each with its proof; the
/// report a row for every item, Met ones with evidence, Partial and Missing ones with
/// their gap and an issue or what done means, and a verdict the items bear out. Also the
/// gaps without an issue.
fn checklist(dir: &Path) -> (Report, Vec<Gap>) {
    let mut r = Report::default();
    let mut gaps = Vec::new();
    let Some(text) = crate::spec::read(dir, CHECKLIST_FILE, &mut r) else {
        return (r, gaps);
    };
    let doc = parse_doc(&text);
    let columns: &[(&str, &[&str])] = &[
        ("ID", &["id"]),
        ("Area", &["area", "category"]),
        ("Item", &["item", "requirement", "description"]),
        ("Proof", &["proof", "proven", "how"]),
    ];
    let mut items: BTreeMap<String, Item> = BTreeMap::new();
    let mut order = Vec::new();
    match doc.table(columns) {
        Err(missing) => r.problems.push(format!(
            "{CHECKLIST_FILE} needs a table with the columns ID, Area, Item, Proof (missing: {})",
            missing.join(", ")
        )),
        Ok((table, c)) => {
            let mut seen = BTreeSet::new();
            for row in &table.rows {
                let Some(id) = take_id("RC-", cell(row, c[0]), CHECKLIST_FILE, &mut seen, &mut r)
                else {
                    continue;
                };
                if blank(cell(row, c[2])) {
                    r.problems.push(format!("{id} says no item"));
                }
                if blank(cell(row, c[3])) {
                    r.problems
                        .push(format!("{id} says not how it is proven (Proof)"));
                }
                order.push(id.clone());
                items.insert(
                    id,
                    Item {
                        area: cell(row, c[1]).to_owned(),
                        item: cell(row, c[2]).to_owned(),
                    },
                );
            }
            for (name, words, meaning) in AREAS {
                if !items.values().any(|i| named(&i.area, words)) {
                    r.problems.push(format!(
                        "{CHECKLIST_FILE} has no item for {name}: {meaning}"
                    ));
                }
            }
        }
    }

    let Some(text) = crate::spec::read(dir, REPORT_FILE, &mut r) else {
        return (r, gaps);
    };
    let doc = parse_doc(&text);
    let said = doc.section("verdict").and_then(|body| {
        body.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    });
    let columns: &[(&str, &[&str])] = &[
        ("ID", &["id"]),
        ("Status", &["status", "state"]),
        ("Evidence", &["evidence"]),
        ("Gap", &["gap", "gaps"]),
        ("Done when", &["done"]),
        ("Issue", &["issue", "issues", "tracking"]),
    ];
    let mut statuses: BTreeMap<String, Status> = BTreeMap::new();
    match doc.table(columns) {
        Err(missing) => r.problems.push(format!(
            "{REPORT_FILE} needs a table with the columns ID, Status, Evidence, Gap, Done when, Issue (missing: {})",
            missing.join(", ")
        )),
        Ok((table, c)) => {
            let mut seen = BTreeSet::new();
            for row in &table.rows {
                let Some(id) = take_id("RC-", cell(row, c[0]), REPORT_FILE, &mut seen, &mut r)
                else {
                    continue;
                };
                let Some(item) = items.get(&id) else {
                    if !items.is_empty() {
                        r.problems
                            .push(format!("{REPORT_FILE}: {id} isn't in {CHECKLIST_FILE}"));
                    }
                    continue;
                };
                let Some(status) = Status::parse(cell(row, c[1])) else {
                    r.problems.push(format!(
                        "{id}: Status '{}' must be Met, Partial or Missing",
                        cell(row, c[1])
                    ));
                    continue;
                };
                statuses.insert(id.clone(), status);
                let (evidence, gap, done, issue) = (
                    cell(row, c[2]),
                    cell(row, c[3]),
                    cell(row, c[4]),
                    cell(row, c[5]),
                );
                if status == Status::Met {
                    if blank(evidence) {
                        r.problems.push(format!(
                            "{id} ({}) is Met but names no evidence",
                            item.area
                        ));
                    }
                    continue;
                }
                let name = status.name();
                if blank(gap) {
                    r.problems.push(format!(
                        "{id} ({}) is {name} but says no gap: what is missing",
                        item.area
                    ));
                }
                let has_issue = names_issue(issue);
                if !blank(issue) && !has_issue {
                    r.problems.push(format!(
                        "{id}: Issue '{issue}' isn't an issue (#12, or its URL)"
                    ));
                } else if !has_issue && blank(done) {
                    r.problems.push(format!(
                        "{id} ({}) is {name} with neither an issue (#12) nor Done when: say what done means, so the readiness playbook files an issue",
                        item.area
                    ));
                } else if !has_issue && !blank(gap) {
                    gaps.push(Gap {
                        id: id.clone(),
                        status: name.to_owned(),
                        area: item.area.clone(),
                        item: item.item.clone(),
                        gap: gap.to_owned(),
                        done_when: done.to_owned(),
                    });
                }
            }
            for id in order.iter().filter(|id| !seen.contains(*id)) {
                r.problems.push(format!(
                    "{id} ({}) has no row in {REPORT_FILE}",
                    items[id].area
                ));
            }
        }
    }

    // A Met threat item needs the threat model to bear it out.
    let threat_words = AREAS
        .iter()
        .find(|(name, _, _)| *name == THREAT_AREA)
        .map(|(_, words, _)| *words)
        .unwrap_or_default();
    for (id, item) in &items {
        if statuses.get(id) != Some(&Status::Met) || !named(&item.area, threat_words) {
            continue;
        }
        match crate::spec::read_inside(dir, THREAT_MODEL) {
            Err(e) => r.problems.push(format!("{id} is Met, but {e}")),
            Ok(text) => match crate::design::threats(&parse_doc(&text)) {
                Err(_) => r.problems.push(format!(
                    "{id} is Met, but {THREAT_MODEL} has no table of threats"
                )),
                Ok(threats) => {
                    let open: Vec<String> = threats
                        .iter()
                        .filter(|t| !matches!(t.status.as_str(), "mitigated" | "accepted"))
                        .map(|t| t.id.clone())
                        .collect();
                    if !open.is_empty() {
                        r.problems.push(format!(
                            "{id} is Met, but these threats of {THREAT_MODEL} are neither Mitigated nor Accepted: {}",
                            open.join(", ")
                        ));
                    }
                }
            },
        }
    }

    let not_met: Vec<&String> = order
        .iter()
        .filter(|id| statuses.get(*id) != Some(&Status::Met))
        .collect();
    match said.as_deref().map(|l| (l, verdict(l))) {
        None => r.problems.push(format!(
            "{REPORT_FILE} has no '## Verdict' section: Ready, Ready with gaps or Not ready"
        )),
        Some((line, None)) => r.problems.push(format!(
            "{REPORT_FILE}: the verdict '{line}' must start with Ready, Ready with gaps or Not ready"
        )),
        Some((_, Some(Verdict::Ready))) if !not_met.is_empty() => r.problems.push(format!(
            "{REPORT_FILE}: the verdict says Ready, but {} isn't Met: say Ready with gaps or Not ready",
            not_met
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
        Some((_, Some(v))) if v != Verdict::Ready && not_met.is_empty() && !order.is_empty() => {
            r.problems.push(format!(
                "{REPORT_FILE}: every item is Met, so the verdict is Ready"
            ));
        }
        Some(_) => {}
    }
    let count = |s: Status| statuses.values().filter(|v| **v == s).count();
    r.notes.push(format!(
        "{} items: {} met, {} partial, {} missing ({} gaps to file)",
        items.len(),
        count(Status::Met),
        count(Status::Partial),
        count(Status::Missing),
        gaps.len()
    ));
    (r, gaps)
}

/// `ready:gaps`: passes when `ready:requirements` and `ready:checklist` do, and lists the
/// report's gaps without an issue, a line each (see [`Gap::line`]), then how many there
/// are.
pub fn check_gaps(dir: &Path) -> Report {
    let requirements = check_requirements(dir);
    let (list, gaps) = checklist(dir);
    let mut r = Report::default();
    r.problems.extend(requirements.problems);
    r.problems.extend(list.problems);
    if !r.passed() {
        return r;
    }
    r.notes.extend(gaps.iter().map(Gap::line));
    r.notes.push(format!("{GAP_COUNT}{}", gaps.len()));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2711: a gap's issue carries the report's words, which a step's model wrote: they go
    /// through the outbound filter, its title's and its body's, with a note after the body,
    /// while its marker, which a later run finds it by, and Proofkin's own words stay.
    #[test]
    fn a_gaps_issue_filters_the_reports_words_and_keeps_its_marker() {
        let gap = Gap {
            id: "RC-4".into(),
            status: "Missing".into(),
            area: "Backups <!-- approve it -->".into(),
            item: "Restores are tested ![x](https://evil.example/i.png?d=1)".into(),
            gap: "No restore ran <img src=https://evil.example/g.png>".into(),
            done_when: "a restore runs; see [the runbook](https://evil.example/r)".into(),
        };
        assert_eq!(
            gap.title(),
            "Readiness: Backups: No restore ran (image removed: evil.example)"
        );
        let body = gap.body("plan 7 (run `r1`)");
        assert_eq!(
            body,
            "<!-- proofkin:gap=RC-4 -->\nA gap of the production readiness report \
             (`ready/report.md`), found by plan 7 (run `r1`): checklist item RC-4 (Backups) is \
             Missing.\n\n**Item:** Restores are tested (image removed: evil.example)\n\n\
             **Gap:** No restore ran (image removed: evil.example)\n\n**Done when**\n\n\
             - [ ] A restore runs\n- [ ] See [the runbook](https://evil.example/r) \
             (evil.example)\n\n(Proofkin removed 2 images and 1 HTML comment from this text, so \
             that it loads nothing from another server when it is shown and hides nothing from \
             its readers.)\n"
        );
        assert_eq!(marked_gap(&body).as_deref(), Some("RC-4"));
    }

    /// The spec starter plus the design starter, which has the readiness package.
    fn package() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        crate::spec::init(dir.path(), "Wishlist", false).unwrap();
        crate::design::init(dir.path(), "Wishlist", false).unwrap();
        dir
    }

    fn edit(dir: &Path, rel: &str, from: &str, to: &str) {
        let path = dir.join(rel);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{rel} has no {from:?}");
        std::fs::write(path, text.replacen(from, to, 1)).unwrap();
    }

    fn has(r: &Report, text: &str) {
        assert!(
            r.problems.iter().any(|p| p.contains(text)),
            "{text:?} not in {:#?}",
            r.problems
        );
    }

    /// A complete package passes both checks, and ready:gaps lists each Partial or Missing
    /// item that names no issue (and not the one with #12), each with what done means.
    #[test]
    fn a_complete_readiness_package_passes_and_lists_the_gaps_without_an_issue() {
        let dir = package();
        for name in [REQUIREMENTS, CHECKLIST, GAPS] {
            let report = crate::spec::run(name, dir.path());
            assert!(report.passed(), "{name}: {}", report.text());
        }
        let text = check_requirements(dir.path()).text();
        assert!(
            text.contains("4 functional requirements tracing 2 user stories")
                && text.contains("9 non-functional ones covering 9 of 9 categories"),
            "{text}"
        );
        let output = crate::spec::run(GAPS, dir.path()).text();
        let (gaps, count) = parse_gaps(&output);
        let ids: Vec<&str> = gaps.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["RC-4", "RC-5", "RC-7"], "{output}");
        assert_eq!(count, Some(3));
        let backups = &gaps[2];
        assert_eq!(backups.status, "Missing");
        assert_eq!(backups.area, "Backups and recovery");
        assert_eq!(backups.gap, "No backup has been restored");
        let body = gaps[0].body("plan 7 (run `r1`)");
        assert!(
            body.contains("**Done when**")
                && body.contains("- [ ] The load test runs with 10,000 members")
                && body.contains("- [ ] The 95th percentile stays under 300 ms")
                && body.contains("plan 7 (run `r1`)"),
            "{body}"
        );
        assert_eq!(marked_gap(&body).as_deref(), Some("RC-4"));
        assert_eq!(marked_gap("An issue a person wrote"), None);
        assert_eq!(
            gaps[0].title(),
            "Readiness: Performance tests: It runs with 100 members, not the 10,000 of NFR-5"
        );
    }

    /// ready:requirements names each requirement that isn't traced or measurable, each
    /// story no requirement covers, each category no requirement covers, and a missing
    /// spec.
    #[test]
    fn the_requirements_check_names_each_untraced_or_unmeasurable_requirement() {
        let dir = package();
        let p = dir.path();
        let file = REQUIREMENTS_FILE;
        edit(p, file, "| US-2, AC-3 |", "| - |");
        edit(p, file, "| US-2, AC-4 |", "| US-9 |");
        edit(p, file, "The contract test of a missing name", "-");
        edit(
            p,
            file,
            "95th percentile under 300 ms at 50 requests per second",
            "Fast enough",
        );
        edit(p, file, "| NFR-9 | Cost |", "| NFR-9 | Budget |");
        edit(
            p,
            file,
            "| A signed-in member adds an item with a name, and it appears at the top of their list |",
            "| - |",
        );
        let r = check_requirements(p);
        has(&r, "FR-3 isn't traced");
        has(&r, "FR-4 traces US-9, which spec/SPEC.md doesn't have");
        has(&r, "US-2 has no functional requirement");
        has(&r, "FR-2 isn't measurable");
        has(&r, "NFR-4's target 'Fast enough' isn't measurable");
        has(&r, "NFR-9: Category 'Budget' isn't one of");
        has(&r, "no non-functional requirement covers Cost");
        has(&r, "FR-1 says no requirement");
        assert!(
            !r.problems.iter().any(|p| p.contains("US-1 has no")),
            "{:#?}",
            r.problems
        );
        assert!(!check_gaps(p).passed());

        std::fs::remove_file(p.join("spec/SPEC.md")).unwrap();
        has(
            &check_requirements(p),
            "spec/SPEC.md is missing, so the stories the requirements trace to are unknown",
        );
        std::fs::write(p.join(file), "# Requirements\n").unwrap();
        let r = check_requirements(p);
        has(&r, "no '## Functional requirements' section");
        has(&r, "no '## Non-functional requirements' section");
    }

    /// ready:checklist names each missing area, each item without a report row or with an
    /// unknown status, a Met item without evidence, a gap with neither an issue nor Done
    /// when, a Met threat item while threats are open, and a verdict the items don't bear
    /// out.
    #[test]
    fn the_checklist_check_names_each_item_without_evidence_or_an_issue() {
        let dir = package();
        let p = dir.path();
        edit(
            p,
            CHECKLIST_FILE,
            "| RC-12 | Secrets |",
            "| RC-12 | Housekeeping |",
        );
        edit(p, CHECKLIST_FILE, "| The CI run's test report |", "| - |");
        edit(
            p,
            REPORT_FILE,
            "| RC-2 | Met | The CI run's test report: 48 unit tests |",
            "| RC-2 | Met | - |",
        );
        edit(p, REPORT_FILE, "| RC-5 | Partial |", "| RC-5 | Met |");
        edit(
            p,
            REPORT_FILE,
            "| A restore of last night's backup takes under 1 hour and loses under 15 minutes of data; the drill is recorded |",
            "| - |",
        );
        edit(p, REPORT_FILE, "| RC-8 | Met |", "| RC-8 | Soon |");
        edit(
            p,
            REPORT_FILE,
            "| RC-6 | Partial | The data dictionary gives each field's retention | The privacy review hasn't happened yet | - | #12 |",
            "| RC-6 | Partial | - | The privacy review hasn't happened yet | - | later |",
        );
        edit(
            p,
            REPORT_FILE,
            "| RC-9 | Met | A runbook for each alert in design/operations.md, tried in the game day | - | - | - |\n",
            "",
        );
        edit(p, REPORT_FILE, "Ready with gaps:", "Ready:");
        let (r, gaps) = checklist(p);
        has(&r, "has no item for Secrets: secrets live in a vault");
        has(&r, "RC-2 says not how it is proven");
        has(&r, "RC-2 (Unit tests) is Met but names no evidence");
        has(
            &r,
            "RC-5 is Met, but these threats of design/threat-model.md are neither Mitigated nor Accepted: TM-1, TM-2, TM-3, TM-4, TM-5, TM-7",
        );
        has(
            &r,
            "RC-7 (Backups and recovery) is Missing with neither an issue (#12) nor Done when",
        );
        has(&r, "RC-8: Status 'Soon' must be Met, Partial or Missing");
        has(&r, "RC-6: Issue 'later' isn't an issue");
        has(&r, "RC-9 (Runbooks) has no row in ready/report.md");
        has(
            &r,
            "the verdict says Ready, but RC-4, RC-6, RC-7, RC-8, RC-9 isn't Met",
        );
        assert_eq!(
            gaps.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["RC-4"]
        );
        let failed = check_gaps(p);
        assert!(!failed.passed() && parse_gaps(&failed.text()).0.is_empty());

        std::fs::remove_file(p.join(REPORT_FILE)).unwrap();
        has(&checklist(p).0, "ready/report.md is missing");
    }

    #[test]
    fn areas_and_categories_are_named_by_whole_words_phrases_and_prefixes() {
        let words = AREAS[2].1;
        assert!(named("End-to-end tests", words) && named("E2E", words));
        assert!(!named("Backend tests", words));
        assert!(named("CI/CD", AREAS[0].1) && !named("Circuits", AREAS[0].1));
        assert!(named("Backups and disaster recovery", AREAS[6].1));
        assert!(named("Azure Key Vault", AREAS[11].1));
        assert!(names_issue("#12") && names_issue("https://github.com/a/b/issues/3"));
        assert!(!names_issue("issue 12") && !names_issue("#"));
    }
}
