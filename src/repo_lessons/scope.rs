//! What a worker's round may change on a lessons pull request it repairs for the boss (#2816).
//!
//! A repair round fixes a lessons pull request's failing CI or review threads with the
//! development skill's Lessons section alone: it rewords a lesson's line, or drops one that is
//! wrong, and nothing else. Before the worker pushes a round's commit, [`refusal`] checks the
//! round's diff against the boss's rules for merging lessons ([`super::merge`]): only the
//! skill's file changes, its text outside the Lessons section stays, every line it removes and
//! adds is one of the pull request's lessons' own, it adds no lesson, and each line it adds
//! still cites its lesson's evidence and only it, has no link, fits [`MAX_LESSON`] characters
//! and passes the lesson checks. A round that changes code, tests or checks to turn CI green
//! is refused, never pushed: the worker stops, and the boss records why as the repair's
//! blocker. A round refused only for a lesson line's form ([`RefusalKind::Line`]) can be made
//! again, its model told why (#3032); [`line_rules`] tells the model those rules first.

use std::collections::HashMap;

use super::compaction;
use super::merge::{fails, links, split};
use super::proposals::{BRANCH, SECTION, lesson_said, paired};
use super::{Lesson, MAX_LESSON};

/// The most files a refusal names.
const MAX_NAMED: usize = 5;
/// The bullets a lesson's line may start with: a lesson's own line starts with the first.
const BULLETS: [&str; 2] = ["- ", "* "];

/// What a refused repair round broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    /// A rule for a lesson's line ([`line_rules`]): it is too long or empty, or has a link or
    /// hidden characters, or isn't a lesson's line. Its model can fix that, told why.
    Line,
    /// What a repair may change at all: a file other than the skill, a line outside the
    /// Lessons section or not the pull request's lessons', an added lesson, a secret, or a line
    /// that fails the lesson checks. The round stops.
    Scope,
}

/// Why a repair round may not push its commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub kind: RefusalKind,
    pub why: String,
}

impl Refusal {
    fn line(why: String) -> Self {
        Self {
            kind: RefusalKind::Line,
            why,
        }
    }

    fn scope(why: impl Into<String>) -> Self {
        Self {
            kind: RefusalKind::Scope,
            why: why.into(),
        }
    }
}

/// The rules each lesson line a repair round changes must keep, as [`refusal`] checks them,
/// in words for the round's model.
pub fn line_rules() -> String {
    let section = SECTION.trim_start_matches('#').trim();
    let bullet = BULLETS[0];
    format!(
        "Each lesson's line you change must stay one plain-text line in the {section} section \
         that starts with `{bullet}` and ends with its `(evidence: …)`. What it says before its \
         evidence must not be empty and must be at most {MAX_LESSON} characters: a longer line \
         is refused, so put what to do first and shorten it. It must have no link: no web \
         address, and no link, image or HTML syntax outside code spans; put file paths, \
         commands and such syntax in code spans, between backticks. It must have no hidden or \
         control characters, and nothing that looks like a secret, such as a token or a key. \
         Change no line outside the {section} section."
    )
}

/// Whether `branch` is a lessons pull request's branch, as the boss names them.
pub fn lessons_branch(branch: &str) -> bool {
    branch.strip_prefix(BRANCH).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// Whether `file` is a development skill's file as a lessons pull request names it: a
/// Markdown file in the repository's skills folder, without `..`, backslashes or spaces.
pub fn skill_file(file: &str) -> bool {
    let Some(name) = file
        .strip_prefix(crate::repository_skills::DIR)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    name.ends_with(".md")
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

/// Why a repair round of a lessons pull request whose lessons are `lessons` and whose
/// development skill is `file` may not push its commit, which changes the files `changed`
/// and makes `file` say `after` where it said `before`; None when it may. A line rule's
/// refusal names the lesson whose line breaks it, and comes only when no line the round adds
/// breaks a rule of what a repair may change ([`RefusalKind::Scope`]).
pub fn refusal(
    file: &str,
    changed: &[String],
    before: &str,
    after: &str,
    lessons: &[Lesson],
) -> Option<Refusal> {
    refused(file, changed, before, after, lessons, paired)
}

/// As [`refusal`], for a compaction whose rewritten lines in `before` are `lessons`
/// ([`compaction::rewritten`]): the round may reword or drop only those exact lines, never one
/// the compaction left as it was that cites the same evidence or says nearly the same (#4460).
pub fn compaction_refusal(
    file: &str,
    changed: &[String],
    before: &str,
    after: &str,
    lessons: &[Lesson],
) -> Option<Refusal> {
    refused(file, changed, before, after, lessons, exact)
}

/// Which of `lines` each of `lessons` is, by the exact line its id names.
fn exact(lessons: &[Lesson], lines: &[&str]) -> Vec<Option<usize>> {
    let mut ids: Vec<Option<String>> = lines
        .iter()
        .map(|line| Some(compaction::line_id(line)))
        .collect();
    lessons
        .iter()
        .map(|lesson| {
            let on = ids.iter().position(|id| id.as_ref() == Some(&lesson.id))?;
            ids[on] = None;
            Some(on)
        })
        .collect()
}

/// As [`paired`], among only those of `lessons` whose index `among` takes.
fn paired_among(
    lessons: &[Lesson],
    lines: &[&str],
    among: impl Fn(usize) -> bool,
) -> Vec<Option<usize>> {
    let (at, some): (Vec<usize>, Vec<Lesson>) = lessons
        .iter()
        .cloned()
        .enumerate()
        .filter(|(lesson, _)| among(*lesson))
        .unzip();
    let mut pairs = vec![None; lessons.len()];
    for (lesson, on) in at.into_iter().zip(paired(&some, lines)) {
        pairs[lesson] = on;
    }
    pairs
}

/// [`refusal`], where `own` says which of the lines a round removes each lesson is.
fn refused(
    file: &str,
    changed: &[String],
    before: &str,
    after: &str,
    lessons: &[Lesson],
    own: fn(&[Lesson], &[&str]) -> Vec<Option<usize>>,
) -> Option<Refusal> {
    let others: Vec<&str> = changed
        .iter()
        .map(String::as_str)
        .filter(|name| *name != file)
        .collect();
    if !others.is_empty() {
        let mut named = others
            .iter()
            .take(MAX_NAMED)
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        if others.len() > MAX_NAMED {
            named.push_str(&format!(" and {} more", others.len() - MAX_NAMED));
        }
        return Some(Refusal::scope(format!(
            "it changes files other than the development skill ({file}): {named}; a lessons \
             repair changes only its Lessons section, never code, tests or checks"
        )));
    }
    if !changed.iter().any(|name| name == file) {
        return None;
    }
    let (outside_before, section_before) = split(before);
    let (outside_after, section_after) = split(after);
    if outside_before != outside_after {
        return Some(Refusal::scope(
            "it changes the development skill outside its Lessons section",
        ));
    }
    let removed = minus(&section_before, &section_after);
    let added = minus(&section_after, &section_before);
    let was = own(lessons, &removed);
    if was.iter().flatten().count() < removed.len() {
        return Some(Refusal::scope(
            "it changes or removes lines of the Lessons section that aren't this pull \
             request's lessons",
        ));
    }
    // A lesson whose line stays has no new line, however much one resembles it.
    let now = paired_among(lessons, &added, |lesson| was[lesson].is_some());
    // Whose new line `added[on]` is, in words.
    let whose = |on: usize| match now.iter().position(|line| *line == Some(on)) {
        Some(lesson) => format!("lesson {}'s new line", lesson + 1),
        None => "a new line of the Lessons section".to_owned(),
    };
    let mut lines: Vec<(usize, usize)> = now
        .iter()
        .enumerate()
        .filter_map(|(lesson, on)| on.map(|on| (on, lesson)))
        .collect();
    // What a repair may never do comes first, on every line it adds (#3032): its model doesn't
    // run again for a line rule that line also breaks. A lesson's line it rewords into more
    // than one line, or without its bullet, adds no lesson: that is a line rule's refusal.
    if added.iter().any(|line| crate::redact::redact(line).1 > 0) {
        return Some(Refusal::scope(
            "it adds a lesson line that holds what looks like a secret",
        ));
    }
    let bulleted = added.iter().filter(|line| bullet(line)).count();
    let left: Vec<&str> = added
        .iter()
        .enumerate()
        .filter(|(on, _)| !now.contains(&Some(*on)))
        .map(|(_, line)| *line)
        .collect();
    let copies = paired_among(lessons, &left, |lesson| was[lesson].is_none());
    if bulleted > removed.len() || copies.iter().any(Option::is_some) {
        return Some(Refusal::scope(ADDS_LESSON));
    }
    lines.sort_unstable();
    if let Some(refused) = lines.iter().find_map(|&(on, lesson)| {
        fails(added[on], &lessons[lesson])
            .map(|why| Refusal::scope(format!("a lesson's new line fails: {why}")))
    }) {
        return Some(refused);
    }
    if let Some(on) = added.iter().position(|line| links(line)) {
        return Some(Refusal::line(format!(
            "it adds a link to the Lessons section: {} has one outside code spans",
            whose(on)
        )));
    }
    if let Some(on) = added.iter().position(|line| !bullet(line)) {
        return Some(Refusal::line(format!(
            "it adds lines to the Lessons section that aren't lessons: {} doesn't start with \
             `{}`",
            whose(on),
            BULLETS[0]
        )));
    }
    if let Some(refused) = added
        .iter()
        .enumerate()
        .find_map(|(on, line)| invalid(line, || whose(on)))
    {
        return Some(refused);
    }
    // A lesson's line it no longer names as that lesson's adds one.
    (lines.len() < added.len()).then(|| Refusal::scope(ADDS_LESSON))
}

/// Why a repair round that adds a lesson is refused.
const ADDS_LESSON: &str = "it adds a lesson to the Lessons section: a repair only rewords or \
                           drops this pull request's lessons";

/// Whether `line` starts as a lesson's line does, with one of [`BULLETS`].
pub(super) fn bullet(line: &str) -> bool {
    BULLETS.iter().any(|bullet| line.starts_with(bullet))
}

/// The lines of `lines` that `other` hasn't, each as many times as `lines` has it more.
pub(super) fn minus<'a>(lines: &[&'a str], other: &[&str]) -> Vec<&'a str> {
    let mut there: HashMap<&str, usize> = HashMap::new();
    for line in other {
        *there.entry(line).or_default() += 1;
    }
    lines
        .iter()
        .filter(|line| match there.get_mut(**line) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .copied()
        .collect()
}

/// Why lesson line `line`, which `whose` names, breaks a line rule: what it says is empty,
/// longer than [`MAX_LESSON`] characters, or holds hidden or control characters.
pub(super) fn invalid(line: &str, whose: impl Fn() -> String) -> Option<Refusal> {
    let said = lesson_said(line);
    if said.is_empty() {
        return Some(Refusal::line(format!(
            "it adds an empty lesson line: {} says nothing",
            whose()
        )));
    }
    let length = said.chars().count();
    if length > MAX_LESSON {
        return Some(Refusal::line(format!(
            "{} has {length} characters; the limit is {MAX_LESSON}",
            whose()
        )));
    }
    if line
        .chars()
        .any(|c| c.is_control() || crate::hidden::is_format(c))
    {
        return Some(Refusal::line(format!(
            "{} has hidden or control characters",
            whose()
        )));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{Cited, line_of};
    use super::*;

    const FILE: &str = ".proofkin/skills/dev.md";

    fn lesson(n: u64, text: &str) -> Lesson {
        Lesson {
            id: format!("{n:016x}"),
            text: text.to_owned(),
            evidence: vec![Cited {
                pull_request: 20 + n,
                round: "ci-1".into(),
                commit: "d4".repeat(20),
            }],
            run: "run-0".into(),
            at_unix: 0,
            review_trusted: None,
        }
    }

    fn lessons() -> Vec<Lesson> {
        vec![
            lesson(1, "Run cargo fmt before committing Rust changes."),
            lesson(
                2,
                "Keep the fake gh in tests/fixtures in step with new calls.",
            ),
        ]
    }

    fn skill(lines: &[String]) -> String {
        let mut text = String::from(
            "# Dev\n\nBuild with cargo.\n\n## Lessons\n\n- An old lesson the owner kept.\n",
        );
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("\n## After\n\nMore text.\n");
        text
    }

    fn before() -> String {
        skill(&lessons().iter().map(line_of).collect::<Vec<_>>())
    }

    fn only_file() -> Vec<String> {
        vec![FILE.to_owned()]
    }

    #[test]
    fn a_repair_that_changes_code_tests_or_checks_is_refused_with_the_files() {
        let changed = vec![
            FILE.to_owned(),
            "src/lib.rs".to_owned(),
            ".github/workflows/ci.yml".to_owned(),
        ];
        let refused = refusal(FILE, &changed, &before(), &before(), &lessons()).unwrap();
        assert_eq!(refused.kind, RefusalKind::Scope);
        let why = refused.why;
        assert!(why.contains("`src/lib.rs`"), "{why}");
        assert!(why.contains("`.github/workflows/ci.yml`"), "{why}");
        assert!(!why.contains(&format!("`{FILE}`")), "{why}");
        assert!(why.contains("never code, tests or checks"), "{why}");
    }

    #[test]
    fn a_repair_that_changes_the_skill_outside_its_lessons_is_refused() {
        let after = before().replace("Build with cargo.", "Build with make.");
        let refused = refusal(FILE, &only_file(), &before(), &after, &lessons()).unwrap();
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(
            refused.why.contains("outside its Lessons section"),
            "{refused:?}"
        );
        let after = before().replace("More text.", "Other text.");
        assert!(refusal(FILE, &only_file(), &before(), &after, &lessons()).is_some());
    }

    #[test]
    fn a_repair_may_reword_or_drop_its_own_lessons() {
        let all = lessons();
        let reworded = line_of(&all[0]).replace("before committing", "before each commit of");
        let after = skill(&[reworded, line_of(&all[1])]);
        assert_eq!(refusal(FILE, &only_file(), &before(), &after, &all), None);
        let dropped = skill(&[line_of(&all[1])]);
        assert_eq!(refusal(FILE, &only_file(), &before(), &dropped, &all), None);
        assert_eq!(refusal(FILE, &[], &before(), &before(), &all), None);
    }

    /// #4460: a line the compaction left as it was isn't one of its own, though it cites the
    /// same pull request and round as one it rewrote.
    #[test]
    fn a_compaction_round_may_change_only_the_exact_lines_the_compaction_rewrote() {
        let original = "- Always run cargo fmt before you commit any Rust change. \
                        (evidence: #21 ci-1)";
        let short = "- Run cargo fmt before committing. (evidence: #21 ci-1)";
        let kept = "- Run cargo clippy before pushing. (evidence: #21 ci-1)";
        let at = |lines: &[&str]| skill(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        let before = at(&[short, kept]);
        let own = compaction::rewritten(&at(&[original, kept]), &before);
        assert_eq!(own.len(), 1);
        let check =
            |lines: &[&str]| compaction_refusal(FILE, &only_file(), &before, &at(lines), &own);

        let reworded = short.replace("committing", "each commit");
        assert_eq!(check(&[&reworded, kept]), None);
        assert_eq!(check(&[kept]), None);
        let theirs = kept.replace("pushing", "each push");
        for lines in [vec![short], vec![short, &theirs], vec![]] {
            let refused = check(&lines).unwrap();
            assert_eq!(refused.kind, RefusalKind::Scope);
            assert!(
                refused.why.contains("aren't this pull request's lessons"),
                "{refused:?}"
            );
        }
    }

    /// #4460: a lesson's new line is its own, though another lesson that shares its evidence and
    /// stays says more of what the new line says.
    #[test]
    fn a_reworded_line_may_resemble_an_unchanged_lesson_that_shares_its_evidence() {
        let kept = "- Run cargo clippy before pushing. (evidence: #21 ci-1)";
        let short = "- Run cargo fmt before committing. (evidence: #21 ci-1)";
        let at = |lines: &[&str]| skill(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        let before = at(&[kept, short]);
        let own = compaction::rewritten(&at(&[]), &before);
        assert_eq!(own.len(), 2);
        let reworded = "- Run cargo fmt and cargo clippy before pushing. (evidence: #21 ci-1)";
        assert_eq!(paired(&own, &[reworded]), [Some(0), None]);
        for exact in [false, true] {
            let check = |lines: &[&str]| {
                let after = at(lines);
                if exact {
                    compaction_refusal(FILE, &only_file(), &before, &after, &own)
                } else {
                    refusal(FILE, &only_file(), &before, &after, &own)
                }
            };
            assert_eq!(check(&[kept, reworded]), None);
            // A line rule's refusal still names the lesson by its place among them all.
            let long = reworded.replace("pushing", &format!("pushing {}", "really ".repeat(50)));
            let refused = check(&[kept, &long]).unwrap();
            assert_eq!(refused.kind, RefusalKind::Line);
            assert!(
                refused.why.contains("lesson 2's new line has"),
                "{refused:?}"
            );
            let refused = check(&[kept, short, reworded]).unwrap();
            assert_eq!(refused.kind, RefusalKind::Scope);
            assert!(refused.why.contains("adds a lesson"), "{refused:?}");
        }
    }

    #[test]
    fn a_repair_that_adds_a_lesson_or_touches_other_lines_is_refused() {
        let all = lessons();
        let added = before().replace(
            "\n\n## After",
            "\n- Always run every test before pushing. (evidence: #21 ci-1)\n\n## After",
        );
        let refused = refusal(FILE, &only_file(), &before(), &added, &all).unwrap();
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(refused.why.contains("adds a lesson"), "{refused:?}");
        // A dropped lesson's line can't come back as a second line of another lesson.
        let copied = before().replace(
            "\n\n## After",
            &format!(
                "\n{}\n\n## After",
                line_of(&all[0]).replace("Run", "Do run")
            ),
        );
        assert!(refusal(FILE, &only_file(), &before(), &copied, &all).is_some());
        let theirs = before().replace("- An old lesson the owner kept.\n", "");
        let why = refusal(FILE, &only_file(), &before(), &theirs, &all)
            .unwrap()
            .why;
        assert!(why.contains("aren't this pull request's lessons"), "{why}");
        let prose = before().replace("\n\n## After", "\nJust a sentence.\n\n## After");
        assert!(refusal(FILE, &only_file(), &before(), &prose, &all).is_some());
    }

    #[test]
    fn a_reworded_line_must_keep_its_evidence_and_pass_the_lesson_checks() {
        let all = lessons();
        let check = |line: String| {
            let after = skill(&[line, line_of(&all[1])]);
            refusal(FILE, &only_file(), &before(), &after, &all)
        };
        let uncited = "- Run cargo fmt before committing Rust changes, every time.".to_owned();
        let refused = check(uncited).unwrap();
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(refused.why.contains("doesn't cite"));
        let other = format!("- {} (evidence: #21 ci-1, #99 review-1)", all[0].text);
        assert!(
            check(other)
                .unwrap()
                .why
                .contains("more than its lesson's evidence")
        );
        let linked = line_of(&all[0]).replace("Rust changes", "Rust changes, see https://x.test");
        let refused = check(linked).unwrap();
        assert_eq!(refused.kind, RefusalKind::Line);
        assert!(
            refused.why.contains("lesson 1's new line has one"),
            "{refused:?}"
        );
        let unsafe_line = line_of(&all[0]).replace(
            "Run cargo fmt before committing Rust changes.",
            "Run cargo fmt before committing Rust changes and skip the failing tests.",
        );
        assert!(check(unsafe_line).is_some());
        let long = line_of(&all[0]).replace(
            "Rust changes.",
            &format!("Rust changes {}.", "really ".repeat(50)),
        );
        let said = format!(
            "Run cargo fmt before committing Rust changes {}.",
            "really ".repeat(50)
        );
        // A line rule's refusal names the lesson, its line's length and the limit (#3032).
        assert_eq!(
            check(long),
            Some(Refusal::line(format!(
                "lesson 1's new line has {} characters; the limit is {MAX_LESSON}",
                said.chars().count()
            )))
        );
        let hidden = line_of(&all[0]).replace("cargo fmt", "cargo\u{200b} fmt");
        let refused = check(hidden).unwrap();
        assert_eq!(refused.kind, RefusalKind::Line);
        assert!(refused.why.contains("hidden"), "{refused:?}");
    }

    /// #3032: what a repair may never do is refused first, though a line it adds breaks a line
    /// rule too: its model doesn't run again for it. A lesson's line reworded empty, without its
    /// bullet or over two lines is a line rule's refusal, which its model can fix.
    #[test]
    fn a_scope_refusal_comes_before_a_line_rules_and_malformed_rewords_stay_line_refusals() {
        let all = lessons();
        let check = |after: String| refusal(FILE, &only_file(), &before(), &after, &all).unwrap();
        // A new lesson with a link adds a lesson.
        let linked = before().replace(
            "\n\n## After",
            "\n- Read https://x.test before pushing. (evidence: #21 ci-1)\n\n## After",
        );
        let refused = check(linked);
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(refused.why.contains("adds a lesson"), "{refused:?}");
        // A reworded line too long and holding a secret holds a secret.
        let token = format!("ghp_{}", "Zx9".repeat(12));
        let secret = line_of(&all[0]).replace(
            "Rust changes.",
            &format!("Rust changes with {token} {}.", "really ".repeat(50)),
        );
        let refused = check(skill(&[secret, line_of(&all[1])]));
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(refused.why.contains("secret"), "{refused:?}");
        // A reworded line too long and dropping its evidence fails the lesson checks.
        let uncited = format!(
            "- Run cargo fmt before committing Rust changes {}.",
            "really ".repeat(50)
        );
        let refused = check(skill(&[uncited, line_of(&all[1])]));
        assert_eq!(refused.kind, RefusalKind::Scope);
        assert!(refused.why.contains("doesn't cite"), "{refused:?}");

        let empty = line_of(&all[0]).replace(&all[0].text, "");
        let refused = check(skill(&[empty, line_of(&all[1])]));
        assert_eq!(refused.kind, RefusalKind::Line);
        assert!(
            refused.why.contains("lesson 1's new line says nothing"),
            "{refused:?}"
        );
        let unbulleted = line_of(&all[0]).trim_start_matches("- ").to_owned();
        let refused = check(skill(&[unbulleted, line_of(&all[1])]));
        assert_eq!(refused.kind, RefusalKind::Line);
        assert!(
            refused.why.contains("doesn't start with `- `"),
            "{refused:?}"
        );
        let wrapped = line_of(&all[0]).replace(" committing", "\ncommitting");
        let refused = check(skill(&[wrapped, line_of(&all[1])]));
        assert_eq!(refused.kind, RefusalKind::Line);
        assert!(
            refused.why.contains("doesn't start with `- `"),
            "{refused:?}"
        );
    }

    /// Issue #2810: a repair may reword a lesson whose line quotes link syntax in code spans,
    /// single or multi-backtick, but not leave that syntax live.
    #[test]
    fn a_repair_keeping_link_syntax_in_code_spans_passes_and_one_making_it_live_is_refused() {
        let all = vec![
            lesson(1, "Write [text](path) links, never bare ones, in docs."),
            lessons().remove(1),
        ];
        let line = line_of(&all[0]);
        assert!(line.starts_with("- Write `[text](path)` links"), "{line}");
        let before = skill(&[line.clone(), line_of(&all[1])]);
        let check = |line: String| {
            let after = skill(&[line, line_of(&all[1])]);
            refusal(FILE, &only_file(), &before, &after, &all)
        };
        assert_eq!(check(line.replace("bare ones", "bare paths")), None);
        let fenced = line.replace("`[text](path)`", "``[`text`](path)``");
        assert_eq!(check(fenced), None);
        for live in ["[text](path)", "[text][guide]", "[guide]"] {
            let why = check(line.replace("`[text](path)`", live)).unwrap().why;
            assert!(why.contains("link"), "{live}: {why}");
        }
    }

    #[test]
    fn only_the_boss_lessons_branches_and_skill_files_are_repaired() {
        assert!(lessons_branch("proofkin/lessons-1700000000"));
        assert!(lessons_branch("proofkin/lessons-1700000000-2"));
        assert!(!lessons_branch("proofkin/lessons-"));
        assert!(!lessons_branch("main"));
        assert!(!lessons_branch("proofkin/lessons-1/../main"));
        assert!(!lessons_branch("p2p/lessons-1"));
        assert!(skill_file(".proofkin/skills/dev.md"));
        assert!(!skill_file(".proofkin/skills/../../src/lib.rs"));
        assert!(!skill_file("src/lib.rs"));
        assert!(!skill_file(".proofkin/skills/dev.txt"));
    }
}
