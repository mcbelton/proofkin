//! Reviewing documents with a model (#1041), and improving them from its findings.
//!
//! The `review-docs` playbook has a peer's model read a folder's documents together with
//! the code and the spec, and write [`REVIEW`]:
//!
//! ```text
//! # Wishlist: review of the documents
//!
//! Reviewed: spec/SPEC.md, design/architecture.md
//!
//! ## Findings
//!
//! ### F1: The components table has no rate limit
//! - Severity: inconsistent
//! - Where: design/architecture.md › Components
//! - Change: document
//! - Suggestion: Add the rate limit to the table and its diagram.
//!
//! ## Diagrams
//!
//! - design/architecture.md: the diagrams match the code, but for the rate limit (F1).
//! ```
//!
//! Each finding has a severity (`wrong`, `missing`, `inconsistent` with the code or another
//! document, `unclear`), where it is (a document, then a section), whether the document or
//! the product should change, and a suggested change. The Diagrams section says, for each
//! reviewed document with a Mermaid diagram, whether its components and flows exist in the
//! code (a missing or invented one is a finding). The built-in check `review:findings`
//! ([`check`]) proves that form. The Documents view shows the findings beside their
//! documents; the owner picks some, and the `improve-docs` playbook applies them after an
//! approval ([`improve_vars`]), under the design checks of the documents they change.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};

use crate::spec::{Report, id_with, read, read_inside};

/// The review a model writes, in the project.
pub const REVIEW: &str = "review/ai-review.md";
/// The built-in check that proves [`REVIEW`]'s form.
pub const CHECK: &str = "review:findings";
/// The playbooks that review documents and apply the findings picked.
pub const REVIEW_PLAYBOOK: &str = "review-docs";
pub const IMPROVE_PLAYBOOK: &str = "improve-docs";

/// How serious a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Wrong,
    Missing,
    Inconsistent,
    Unclear,
}

impl Severity {
    pub const ALL: [Severity; 4] = [
        Severity::Wrong,
        Severity::Missing,
        Severity::Inconsistent,
        Severity::Unclear,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Severity::Wrong => "wrong",
            Severity::Missing => "missing",
            Severity::Inconsistent => "inconsistent",
            Severity::Unclear => "unclear",
        }
    }

    fn parse(text: &str) -> Option<Severity> {
        let word = first_word(text);
        Severity::ALL.into_iter().find(|s| s.name() == word)
    }
}

/// A finding of the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// `F1`, `F2`, ...
    pub id: String,
    pub title: String,
    pub severity: Option<Severity>,
    /// The document it is about (a path in the project), and the section.
    pub document: String,
    pub place: String,
    pub suggestion: String,
    /// The product (its code) should change, not only the document.
    pub product: bool,
}

impl Finding {
    /// The finding in one line, for a plan's step: its id, severity, where it is, what is
    /// wrong and the suggested change.
    pub fn named(&self) -> String {
        let severity = self.severity.map_or("unrated", Severity::name);
        let place = if self.place.is_empty() {
            self.document.clone()
        } else {
            format!("{} › {}", self.document, self.place)
        };
        let change = if self.product {
            " The product should change."
        } else {
            ""
        };
        plain(&format!(
            "{} ({severity}, {place}): {}. Suggestion: {}{change}",
            self.id,
            self.title.trim_end_matches('.'),
            self.suggestion,
        ))
    }

    /// The built-in checks that read the finding's document.
    pub fn checks(&self) -> Vec<&'static str> {
        checks_of(&self.document)
    }

    /// The finding as the web UI shows it (as text).
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "severity": self.severity.map(Severity::name),
            "document": self.document,
            "place": self.place,
            "suggestion": self.suggestion,
            "product": self.product,
            "named": self.named(),
            "checks": self.checks(),
        })
    }
}

/// The built-in checks that read document `path`: the design checks for the design
/// package, and the spec's and the review pack's own.
pub fn checks_of(path: &str) -> Vec<&'static str> {
    let name = path.trim_start_matches("./");
    let checks: &[&str] = match name {
        "design/architecture.md" | "design/workflows.md" => &["design:arch"],
        _ if name.starts_with("design/adr/") => &["design:arch"],
        "design/data-dictionary.md" | "design/dataflow.md" => &["design:data"],
        "design/threat-model.md" => &["design:threats"],
        "design/test-plan.md" => &["design:tests"],
        "design/operations.md" => &["design:ops"],
        "spec/SPEC.md" => &["spec:spec"],
        "review/rehearsal.md" => &["review:rehearsal"],
        _ if crate::preview::REVIEWS.iter().any(|(p, _)| *p == name) => &["review:decks"],
        _ => &[],
    };
    checks.to_vec()
}

/// A review, read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Review {
    /// The documents it says it reviewed.
    pub reviewed: Vec<String>,
    pub findings: Vec<Finding>,
    /// Whether it has a Findings section, and its Diagrams section's text.
    pub has_findings: bool,
    pub diagrams: Option<String>,
    /// What is wrong with its form.
    pub problems: Vec<String>,
}

fn first_word(text: &str) -> String {
    text.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// `text` on one line, its runs of whitespace one space, without `{{` (a playbook's
/// placeholder).
fn plain(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("{{", "{ {")
        .replace("}}", "} }")
}

/// `line` without list markers, emphasis and code marks.
fn bare(line: &str) -> String {
    line.trim()
        .trim_start_matches(['-', '*', '+'])
        .trim()
        .replace(['`', '*'], "")
}

/// (document, section) of a finding's `Where:`, as in `design/x.md › Components`.
fn place_of(text: &str) -> (String, String) {
    let text = text.trim();
    let end = text
        .find(|c: char| c.is_whitespace() || matches!(c, '›' | '>' | '#' | ',' | '(' | ';'))
        .unwrap_or(text.len());
    let document = text[..end]
        .trim_start_matches("./")
        .trim_end_matches([':', '.'])
        .to_owned();
    let place = text[end..]
        .trim()
        .trim_start_matches(['›', '>', '#', ',', ':', '-', ';'])
        .trim()
        .trim_start_matches("section")
        .trim()
        .trim_matches(['(', ')', '"', '\''])
        .trim()
        .to_owned();
    (document, place)
}

/// Reads a review written as [`REVIEW`] is.
pub fn parse(text: &str) -> Review {
    let mut review = Review::default();
    let mut section = String::new();
    let mut fenced = false;
    let mut current: Option<(Finding, Option<String>, bool)> = None;
    let mut last_key = String::new();
    let mut ids = BTreeSet::new();
    let finish = |current: &mut Option<(Finding, Option<String>, bool)>, review: &mut Review| {
        let Some((finding, change, has_place)) = current.take() else {
            return;
        };
        let id = &finding.id;
        if finding.severity.is_none() {
            review.problems.push(format!(
                "{id} has no severity: write '- Severity: wrong', missing, inconsistent or unclear"
            ));
        }
        if !has_place || finding.document.is_empty() {
            review.problems.push(format!(
                "{id} doesn't say where it is: write '- Where: design/architecture.md › Section'"
            ));
        }
        if finding.suggestion.trim().is_empty() {
            review.problems.push(format!(
                "{id} has no suggested change: write '- Suggestion: ...'"
            ));
        }
        match change.as_deref().map(first_word).as_deref() {
            Some("document" | "documents" | "doc" | "docs" | "product" | "code") => {}
            Some(other) => review.problems.push(format!(
                "{id} has Change '{other}': write document or product"
            )),
            None => review.problems.push(format!(
                "{id} doesn't say what should change: write '- Change: document' or product"
            )),
        }
        review.findings.push(finding);
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            if section.contains("diagram")
                && let Some(d) = review.diagrams.as_mut()
            {
                d.push_str(line);
                d.push('\n');
            }
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            finish(&mut current, &mut review);
            section = h.trim().to_lowercase();
            if section.contains("finding") {
                review.has_findings = true;
            } else if section.contains("diagram") {
                review.diagrams.get_or_insert_with(String::new);
            }
            continue;
        }
        if trimmed.starts_with("# ") {
            finish(&mut current, &mut review);
            section.clear();
            continue;
        }
        if section.contains("finding")
            && let Some(h) = trimmed.strip_prefix("### ")
        {
            finish(&mut current, &mut review);
            let h = bare(h);
            let Some(id) = id_with("F", &h) else {
                review.problems.push(format!(
                    "the finding '{h}' has no id: write '### F1: what is wrong'"
                ));
                continue;
            };
            if !ids.insert(id.clone()) {
                review.problems.push(format!("{id} is used twice"));
            }
            let title = h[id.len()..]
                .trim_start_matches([':', '.', '-', '–', '—', ' '])
                .trim()
                .to_owned();
            if title.is_empty() {
                review
                    .problems
                    .push(format!("{id} has no title: say what is wrong"));
            }
            current = Some((
                Finding {
                    id,
                    title,
                    severity: None,
                    document: String::new(),
                    place: String::new(),
                    suggestion: String::new(),
                    product: false,
                },
                None,
                false,
            ));
            last_key.clear();
            continue;
        }
        let item = bare(trimmed);
        if current.is_none() && review.reviewed.is_empty() {
            let rest = ["reviewed:", "documents reviewed:"].iter().find_map(|p| {
                item.get(..p.len())
                    .filter(|head| head.eq_ignore_ascii_case(p))
                    .map(|_| &item[p.len()..])
            });
            if let Some(rest) = rest {
                review.reviewed = rest
                    .split([',', ';'])
                    .map(|p| p.trim().trim_start_matches("./").to_owned())
                    .filter(|p| !p.is_empty())
                    .collect();
                continue;
            }
        }
        if let Some(d) = review.diagrams.as_mut()
            && section.contains("diagram")
        {
            d.push_str(line);
            d.push('\n');
        }
        let Some((finding, change, has_place)) = current.as_mut() else {
            continue;
        };
        if trimmed.is_empty() {
            continue;
        }
        let field = item
            .split_once(':')
            .map(|(k, v)| (k.trim().to_lowercase(), v.trim()));
        match field {
            Some((key, value))
                if matches!(
                    key.as_str(),
                    "severity"
                        | "where"
                        | "location"
                        | "change"
                        | "suggestion"
                        | "suggested change"
                ) =>
            {
                match key.as_str() {
                    "severity" => finding.severity = Severity::parse(value),
                    "where" | "location" => {
                        (finding.document, finding.place) = place_of(value);
                        *has_place = true;
                    }
                    "change" => {
                        finding.product = matches!(first_word(value).as_str(), "product" | "code");
                        *change = Some(value.to_owned());
                    }
                    _ => finding.suggestion = value.to_owned(),
                }
                last_key = key;
            }
            _ if last_key.starts_with("suggest") => {
                finding.suggestion = plain(&format!("{} {item}", finding.suggestion));
            }
            _ => {}
        }
    }
    finish(&mut current, &mut review);
    review
}

/// The findings of [`REVIEW`] in `docs` (the Documents view's documents), if it is there.
pub fn findings_in(docs: &crate::docs::Documents) -> Vec<Finding> {
    docs.get(REVIEW)
        .map(|text| parse(text).findings)
        .unwrap_or_default()
}

/// The built-in check `review:findings`: [`REVIEW`] says which documents it reviewed (each
/// in the folder), and each finding has a valid severity, where it is (a reviewed document),
/// what should change and a suggestion; its Diagrams section covers every reviewed document
/// with a Mermaid diagram.
pub fn check(dir: &Path) -> Report {
    let mut r = Report::default();
    let Some(text) = read(dir, REVIEW, &mut r) else {
        return r;
    };
    let review = parse(&text);
    r.problems
        .extend(review.problems.iter().map(|p| format!("{REVIEW}: {p}")));
    if review.reviewed.is_empty() {
        r.problems.push(format!(
            "{REVIEW} doesn't say what it reviewed: write a line 'Reviewed: design/architecture.md, spec/SPEC.md'"
        ));
    }
    let mut with_diagrams = Vec::new();
    for doc in &review.reviewed {
        match read_inside(dir, doc) {
            Ok(text) => {
                if text.lines().any(|l| l.trim().starts_with("```mermaid")) {
                    with_diagrams.push(doc.clone());
                }
            }
            Err(e) => r
                .problems
                .push(format!("{REVIEW} says it reviewed {doc}, but {e}")),
        }
    }
    if !review.has_findings {
        r.problems.push(format!(
            "{REVIEW} has no '## Findings' section (write it even with none)"
        ));
    }
    for f in &review.findings {
        if f.document.is_empty() {
            continue;
        }
        let reviewed = review.reviewed.contains(&f.document);
        // A missing document can't have been read: it is named where it should be.
        if !reviewed && f.severity != Some(Severity::Missing) {
            r.problems.push(format!(
                "{REVIEW}: {} is about {}, which isn't among the documents it reviewed",
                f.id, f.document
            ));
        }
    }
    match &review.diagrams {
        None => r.problems.push(format!(
            "{REVIEW} has no '## Diagrams' section: say whether each diagram's components and flows exist in the code"
        )),
        Some(said) => {
            for doc in &with_diagrams {
                if !said.contains(doc.as_str()) {
                    r.problems.push(format!(
                        "{REVIEW}: the Diagrams section doesn't say whether the diagrams of {doc} match the code"
                    ));
                }
            }
        }
    }
    let mut counts: BTreeMap<Severity, usize> = BTreeMap::new();
    for f in &review.findings {
        if let Some(s) = f.severity {
            *counts.entry(s).or_default() += 1;
        }
    }
    let by_severity: Vec<String> = counts
        .iter()
        .map(|(s, n)| format!("{n} {}", s.name()))
        .collect();
    r.notes.push(format!(
        "{} documents reviewed, {} findings{}, the diagrams of {} documents checked against the code",
        review.reviewed.len(),
        review.findings.len(),
        if by_severity.is_empty() {
            String::new()
        } else {
            format!(" ({})", by_severity.join(", "))
        },
        with_diagrams.len()
    ));
    r
}

/// The values of the `improve-docs` playbook for the findings `picked` (their ids) of
/// `findings`: `findings`, each picked one in a line of its own joined by `; `, and `checks`,
/// the built-in checks of the documents they are about (left to the playbook's default, the
/// design checks, when no built-in check reads them).
pub fn improve_vars(
    findings: &[Finding],
    picked: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    if picked.is_empty() {
        return Err("pick at least one finding to apply".into());
    }
    let mut named = Vec::new();
    let mut checks = BTreeSet::new();
    for id in picked {
        let finding = findings
            .iter()
            .find(|f| f.id == *id)
            .ok_or_else(|| format!("the review has no finding {id}"))?;
        named.push(finding.named());
        checks.extend(finding.checks());
    }
    let mut vars = BTreeMap::from([("findings".to_owned(), named.join("; "))]);
    if !checks.is_empty() {
        vars.insert(
            "checks".to_owned(),
            checks.into_iter().collect::<Vec<_>>().join(","),
        );
    }
    Ok(vars)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "# Review\n\nReviewed: design/architecture.md, spec/SPEC.md\n\n\
        ## Findings\n\n\
        ### F1: The cache in the diagram doesn't exist\n\
        - Severity: inconsistent\n\
        - Where: design/architecture.md › Components\n\
        - Change: document\n\
        - Suggestion: Take the cache out of the\n  component diagram.\n\n\
        ### F2: Nothing limits a name's length\n\
        - **Severity**: missing\n\
        - Where: `spec/SPEC.md` (Acceptance criteria)\n\
        - Change: product\n\
        - Suggestion: Refuse names over 200 characters.\n\n\
        ## Diagrams\n\n- design/architecture.md: the cache doesn't exist (F1).\n";

    fn folder(review: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "design/architecture.md",
                "# Arch\n\n```mermaid\nflowchart LR\n  a --> cache\n```\n",
            ),
            ("spec/SPEC.md", "# Spec\n"),
            (REVIEW, review),
        ] {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_review_lists_each_findings_severity_place_change_and_suggestion() {
        let review = parse(GOOD);
        assert_eq!(review.problems, Vec::<String>::new());
        assert_eq!(review.reviewed, ["design/architecture.md", "spec/SPEC.md"]);
        let [f1, f2] = &review.findings[..] else {
            panic!("{:?}", review.findings)
        };
        assert_eq!(f1.id, "F1");
        assert_eq!(f1.severity, Some(Severity::Inconsistent));
        assert_eq!(
            (f1.document.as_str(), f1.place.as_str()),
            ("design/architecture.md", "Components")
        );
        assert_eq!(
            f1.suggestion,
            "Take the cache out of the component diagram."
        );
        assert!(!f1.product && f2.product);
        assert_eq!(
            (f2.document.as_str(), f2.place.as_str()),
            ("spec/SPEC.md", "Acceptance criteria")
        );
        assert_eq!(
            f1.named(),
            "F1 (inconsistent, design/architecture.md › Components): The cache in the diagram \
             doesn't exist. Suggestion: Take the cache out of the component diagram."
        );
        assert!(f2.named().ends_with("The product should change."));
        assert_eq!(f1.checks(), ["design:arch"]);
        let report = check(folder(GOOD).path());
        assert!(report.passed(), "{}", report.text());
        assert!(
            report.notes[0].contains("2 findings (1 missing, 1 inconsistent)"),
            "{}",
            report.text()
        );
    }

    #[test]
    fn the_findings_check_refuses_incomplete_findings_and_unchecked_diagrams() {
        let bad = "# Review\n\nReviewed: design/architecture.md, design/gone.md\n\n## Findings\n\n\
            ### The heading has no id\n\
            ### F1: Vague\n- Severity: bad\n- Change: maybe\n\n\
            ### F1: Twice\n- Severity: wrong\n- Where: design/other.md\n- Change: document\n\
            - Suggestion: Fix it.\n";
        let report = check(folder(bad).path());
        let text = report.text();
        for problem in [
            "the finding 'The heading has no id' has no id",
            "F1 has no severity",
            "F1 doesn't say where it is",
            "F1 has no suggested change",
            "F1 has Change 'maybe'",
            "F1 is used twice",
            "says it reviewed design/gone.md, but design/gone.md is missing",
            "F1 is about design/other.md, which isn't among the documents it reviewed",
            "has no '## Diagrams' section",
        ] {
            assert!(text.contains(problem), "{problem}: {text}");
        }
        let unchecked = GOOD.replace("- design/architecture.md: the cache", "- The cache");
        let report = check(folder(&unchecked).path());
        assert!(
            report
                .text()
                .contains("doesn't say whether the diagrams of design/architecture.md match"),
            "{}",
            report.text()
        );
        assert!(
            check(tempfile::tempdir().unwrap().path())
                .text()
                .contains("review/ai-review.md is missing")
        );
    }

    #[test]
    fn the_picked_findings_make_the_improve_plans_values_and_checks() {
        let findings = parse(GOOD).findings;
        let vars = improve_vars(&findings, &["F2"]).unwrap();
        assert!(vars["findings"].starts_with("F2 (missing, spec/SPEC.md › Acceptance"));
        assert!(!vars["findings"].contains("F1"));
        assert_eq!(vars["checks"], "spec:spec");
        let both = improve_vars(&findings, &["F1", "F2"]).unwrap();
        assert_eq!(both["checks"], "design:arch,spec:spec");
        assert!(both["findings"].contains("; F2 ("));
        assert_eq!(
            improve_vars(&findings, &["F9"]).unwrap_err(),
            "the review has no finding F9"
        );
        assert!(improve_vars(&findings, &[]).is_err());
        let readme = Finding {
            document: "README.md".into(),
            ..findings[0].clone()
        };
        assert!(
            !improve_vars(&[readme], &["F1"])
                .unwrap()
                .contains_key("checks")
        );
        assert_eq!(checks_of("design/adr/ADR-0002-x.md"), ["design:arch"]);
        assert_eq!(checks_of("review/leadership.md"), ["review:decks"]);
    }
}
