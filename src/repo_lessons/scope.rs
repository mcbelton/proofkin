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
//! blocker.

use std::collections::{BTreeSet, HashMap};

use super::merge::{fails, links, split};
use super::proposals::{BRANCH, lesson_said, paired};
use super::{Lesson, MAX_LESSON};

/// The most files a refusal names.
const MAX_NAMED: usize = 5;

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
/// and makes `file` say `after` where it said `before`; None when it may.
pub fn refusal(
    file: &str,
    changed: &[String],
    before: &str,
    after: &str,
    lessons: &[Lesson],
) -> Option<String> {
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
        return Some(format!(
            "it changes files other than the development skill ({file}): {named}; a lessons \
             repair changes only its Lessons section, never code, tests or checks"
        ));
    }
    if !changed.iter().any(|name| name == file) {
        return None;
    }
    let (outside_before, section_before) = split(before);
    let (outside_after, section_after) = split(after);
    if outside_before != outside_after {
        return Some("it changes the development skill outside its Lessons section".into());
    }
    let removed = minus(&section_before, &section_after);
    let added = minus(&section_after, &section_before);
    let was = paired(lessons, &removed);
    if was.iter().flatten().count() < removed.len() {
        return Some(
            "it changes or removes lines of the Lessons section that aren't this pull \
             request's lessons"
                .into(),
        );
    }
    if added.iter().any(|line| links(line)) {
        return Some("it adds a link to the Lessons section".into());
    }
    if added
        .iter()
        .any(|line| !line.starts_with("- ") && !line.starts_with("* "))
    {
        return Some("it adds lines to the Lessons section that aren't lessons".into());
    }
    if let Some(why) = added.iter().find_map(|line| invalid(line)) {
        return Some(why);
    }
    let reworded: BTreeSet<usize> = was
        .iter()
        .enumerate()
        .filter_map(|(lesson, on)| on.map(|_| lesson))
        .collect();
    let now = paired(lessons, &added);
    let mut lines: Vec<(usize, usize)> = now
        .iter()
        .enumerate()
        .filter_map(|(lesson, on)| on.map(|on| (on, lesson)))
        .collect();
    if lines.len() < added.len() || lines.iter().any(|(_, lesson)| !reworded.contains(lesson)) {
        return Some(
            "it adds a lesson to the Lessons section: a repair only rewords or drops this pull \
             request's lessons"
                .into(),
        );
    }
    lines.sort_unstable();
    lines.into_iter().find_map(|(on, lesson)| {
        fails(added[on], &lessons[lesson]).map(|why| format!("a lesson's new line fails: {why}"))
    })
}

/// The lines of `lines` that `other` hasn't, each as many times as `lines` has it more.
fn minus<'a>(lines: &[&'a str], other: &[&str]) -> Vec<&'a str> {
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

/// Why lesson line `line` fails the line validation: what it says is empty, longer than
/// [`MAX_LESSON`] characters, or holds hidden or control characters or a secret.
fn invalid(line: &str) -> Option<String> {
    let said = lesson_said(line);
    if said.is_empty() {
        return Some("it adds an empty lesson line".into());
    }
    if said.chars().count() > MAX_LESSON {
        return Some(format!(
            "it adds a lesson longer than {MAX_LESSON} characters"
        ));
    }
    if line
        .chars()
        .any(|c| c.is_control() || crate::hidden::is_format(c))
    {
        return Some("it adds a lesson line with hidden or control characters".into());
    }
    if crate::redact::redact(line).1 > 0 {
        return Some("it adds a lesson line that holds what looks like a secret".into());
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
        let why = refusal(FILE, &changed, &before(), &before(), &lessons()).unwrap();
        assert!(why.contains("`src/lib.rs`"), "{why}");
        assert!(why.contains("`.github/workflows/ci.yml`"), "{why}");
        assert!(!why.contains(&format!("`{FILE}`")), "{why}");
        assert!(why.contains("never code, tests or checks"), "{why}");
    }

    #[test]
    fn a_repair_that_changes_the_skill_outside_its_lessons_is_refused() {
        let after = before().replace("Build with cargo.", "Build with make.");
        let why = refusal(FILE, &only_file(), &before(), &after, &lessons()).unwrap();
        assert!(why.contains("outside its Lessons section"), "{why}");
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

    #[test]
    fn a_repair_that_adds_a_lesson_or_touches_other_lines_is_refused() {
        let all = lessons();
        let added = before().replace(
            "\n\n## After",
            "\n- Always run every test before pushing. (evidence: #21 ci-1)\n\n## After",
        );
        let why = refusal(FILE, &only_file(), &before(), &added, &all).unwrap();
        assert!(why.contains("adds a lesson"), "{why}");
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
        let why = refusal(FILE, &only_file(), &before(), &theirs, &all).unwrap();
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
        assert!(check(uncited).unwrap().contains("doesn't cite"));
        let other = format!("- {} (evidence: #21 ci-1, #99 review-1)", all[0].text);
        assert!(
            check(other)
                .unwrap()
                .contains("more than its lesson's evidence")
        );
        let linked = line_of(&all[0]).replace("Rust changes", "Rust changes, see https://x.test");
        assert!(check(linked).unwrap().contains("link"));
        let unsafe_line = line_of(&all[0]).replace(
            "Run cargo fmt before committing Rust changes.",
            "Run cargo fmt before committing Rust changes and skip the failing tests.",
        );
        assert!(check(unsafe_line).is_some());
        let long = line_of(&all[0]).replace(
            "Rust changes.",
            &format!("Rust changes {}.", "really ".repeat(50)),
        );
        assert!(check(long).unwrap().contains("longer than"));
        let hidden = line_of(&all[0]).replace("cargo fmt", "cargo\u{200b} fmt");
        assert!(check(hidden).unwrap().contains("hidden"));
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
            let why = check(line.replace("`[text](path)`", live)).unwrap();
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
