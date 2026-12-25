//! The excerpt of a failed check's log that a CI-fix round shows its model (issue #1657). A
//! short log is shown whole. Of a longer one, the excerpt shows its first failures in log
//! order, each with the lines around it and each message once, then its last lines, where a
//! test run or a build sums up what failed.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// A log of at most this many lines is shown whole; an excerpt of a longer one has at most
/// this many lines, counting its notes and the lines that mark its gaps.
const EXCERPT_LINES: usize = 400;

/// An excerpt ends with this many of the log's last lines.
const LAST_LINES: usize = 200;

/// The lines an excerpt shows before a failure's line, where its test's name usually is.
const BEFORE: usize = 2;

/// The lines an excerpt shows after a failure's line, where its error goes on.
const AFTER: usize = 12;

/// How far back from a failure's line its test's name is looked for.
const NAME_LINES: usize = 8;

/// A failure's note names at most this many of the tests that hit it.
const NAMED: usize = 3;

/// What a line that says something failed has in it.
const MARKERS: [&str; 8] = [
    "Error:",
    "error[",
    "error:",
    "panicked at",
    "FAILED",
    "AssertionError",
    "Traceback",
    "##[error]",
];

/// What a CI-fix round shows its model of a failed job's or build's log, and the log itself.
#[derive(Debug)]
pub(crate) struct Excerpt {
    /// Its lines, each ending with a newline.
    pub(crate) text: String,
    /// What it holds, as the round's prompt says before it: "Log (all 205 lines)".
    pub(crate) holds: String,
    /// The whole log, redacted as the excerpt is, which the round saves for its model to search.
    pub(crate) log: String,
}

/// A failure in a log: a line with one of [`MARKERS`], and the later lines with its message.
struct Failure {
    /// Its first line.
    at: usize,
    /// The lines an excerpt shows of it.
    shown: Range<usize>,
    /// How many of the log's lines have its message.
    count: usize,
    /// The tests named that hit it, each once: a retried test can hit it again.
    tests: HashSet<String>,
    /// The first of them.
    names: Vec<String>,
}

/// `log`, redacted, whole when it has at most [`EXCERPT_LINES`] lines. Of a longer log, an
/// excerpt of at most that many lines: its first failures in log order, each a line with one
/// of [`MARKERS`] with the lines around it, then its last [`LAST_LINES`] lines. A failure
/// whose message later lines repeat is shown once, followed by a note that says how many
/// tests hit it and names the first few. A line says how many lines each gap leaves out.
/// With the whole log, redacted.
pub(crate) fn excerpt(log: &str) -> Excerpt {
    // Redact before cutting, in case a private key starts before a cut.
    let clean = redacted_log(log);
    let lines: Vec<&str> = clean.lines().collect();
    let total = lines.len();
    if total <= EXCERPT_LINES {
        return Excerpt {
            text: Cut::keeping(0..total).text(&lines),
            holds: format!("Log (all {})", counted(total, "line")),
            log: clean,
        };
    }
    let tail = total - LAST_LINES;
    let mut cut = Cut::keeping(tail..total);
    let (mut shown, mut unshown) = (0, 0);
    for failure in failures(&lines).iter().filter(|failure| failure.at < tail) {
        if unshown == 0 && cut.add(failure) {
            shown += 1;
        } else {
            unshown += 1;
        }
    }
    // A failure just before the last lines makes them start with it.
    let last = total - cut.kept.last().map_or(tail, |range| range.start);
    Excerpt {
        text: cut.text(&lines),
        holds: holds(total, shown, unshown, last),
        log: clean,
    }
}

/// Whether a line of `text` says something failed: has one of [`MARKERS`], as a line the
/// excerpt shows as an error does.
pub(super) fn names_error(text: &str) -> bool {
    text.lines()
        .any(|line| MARKERS.iter().any(|marker| line.contains(marker)))
}

/// What an excerpt of a log of `total` lines holds, as the round's prompt says before it:
/// the first `shown` error lines with the lines around them (`unshown` more didn't fit), then
/// the `last` lines.
fn holds(total: usize, shown: usize, unshown: usize, last: usize) -> String {
    let all = number(total);
    let last = counted(last, "line");
    let errors = match shown {
        0 => {
            return format!(
                "Log (an excerpt of its {all} lines: its last {last}; no line before them shows \
                 an error)"
            );
        }
        1 => "its first error line with the lines around it".to_owned(),
        _ => format!("its first {shown} different error lines with the lines around them"),
    };
    let more = match unshown {
        0 => String::new(),
        1 => "; 1 more error line before them isn't shown".to_owned(),
        _ => format!(
            "; {} more different error lines before them aren't shown",
            number(unshown)
        ),
    };
    format!("Log (an excerpt of its {all} lines: {errors}, then its last {last}{more})")
}

/// The lines an excerpt keeps of a log, and the notes it adds.
struct Cut {
    /// The lines kept, in order and apart from each other.
    kept: Vec<Range<usize>>,
    /// The notes, by the line each follows.
    notes: BTreeMap<usize, Vec<String>>,
}

impl Cut {
    /// A cut that keeps the lines `kept` alone.
    fn keeping(kept: Range<usize>) -> Self {
        Self {
            kept: vec![kept],
            notes: BTreeMap::new(),
        }
    }

    /// How many lines an excerpt of the lines `kept`, with `notes` notes, has: a line marks
    /// each gap.
    fn size(kept: &[Range<usize>], notes: usize) -> usize {
        let mut end = 0;
        let mut size = notes;
        for range in kept {
            size += range.len() + usize::from(range.start > end);
            end = range.end;
        }
        size
    }

    /// Keeps the lines `failure` shows, with a note after them when later lines repeat its
    /// message, if they fit.
    fn add(&mut self, failure: &Failure) -> bool {
        let repeated = failure.count > 1;
        let kept = merged(&self.kept, failure.shown.clone());
        let notes: usize = self.notes.values().map(Vec::len).sum();
        if Self::size(&kept, notes + usize::from(repeated)) > EXCERPT_LINES {
            return false;
        }
        self.kept = kept;
        if repeated {
            self.notes
                .entry(failure.shown.end - 1)
                .or_default()
                .push(note(failure));
        }
        true
    }

    /// The excerpt of `lines`: the lines kept with their notes, and a line for each gap.
    fn text(&self, lines: &[&str]) -> String {
        let mut text = String::new();
        let mut end = 0;
        for range in &self.kept {
            match range.start - end {
                0 => {}
                // A gap of one line takes a line either way: it might as well be that line.
                1 => writeln!(text, "{}", lines[end]).expect("writing to a String"),
                gap => writeln!(text, "[… {} lines left out …]", number(gap))
                    .expect("writing to a String"),
            }
            for at in range.clone() {
                writeln!(text, "{}", lines[at]).expect("writing to a String");
                for note in self.notes.get(&at).into_iter().flatten() {
                    writeln!(text, "{note}").expect("writing to a String");
                }
            }
            end = range.end;
        }
        text
    }
}

/// `kept` with the lines `more` too, ranges that overlap or touch made one.
fn merged(kept: &[Range<usize>], more: Range<usize>) -> Vec<Range<usize>> {
    let mut all = kept.to_vec();
    all.push(more);
    all.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(all.len());
    for range in all {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// The failures in `lines`, in the order each first appears.
fn failures(lines: &[&str]) -> Vec<Failure> {
    let texts: Vec<String> = lines.iter().map(|line| own_text(line)).collect();
    let marked: Vec<usize> = (0..texts.len())
        .filter(|&at| MARKERS.iter().any(|marker| texts[at].contains(marker)))
        .collect();
    let mut failures: Vec<Failure> = Vec::new();
    let mut by_message: HashMap<String, usize> = HashMap::new();
    for (i, &at) in marked.iter().enumerate() {
        // A failure's lines come after the line of the failure before it, and before the lines
        // that lead to the line of the failure after it.
        let from = i.checked_sub(1).map_or(0, |before| marked[before] + 1);
        let to = marked
            .get(i + 1)
            .map_or(texts.len(), |next| next.saturating_sub(BEFORE));
        let (message, named) = message(&texts, at);
        let name = named.or_else(|| test_name(&texts[from.max(at.saturating_sub(NAME_LINES))..at]));
        let index = *by_message.entry(message).or_insert_with(|| {
            failures.push(Failure {
                at,
                shown: shown(&texts[at], at, from..to),
                count: 0,
                tests: HashSet::new(),
                names: Vec::new(),
            });
            failures.len() - 1
        });
        let failure = &mut failures[index];
        failure.count += 1;
        if let Some(name) = name
            && failure.tests.insert(name.clone())
            && failure.names.len() < NAMED
        {
            failure.names.push(name);
        }
    }
    failures
}

/// The lines an excerpt shows of a failure on line `at`, whose text is `text`, of the lines
/// `around` it that are its own: a test's result line, such as cargo's
/// `test tests::adds ... FAILED`, alone; any other with the lines before and after it.
fn shown(text: &str, at: usize, around: Range<usize>) -> Range<usize> {
    if text.ends_with("FAILED") {
        return at..at + 1;
    }
    let end = (at + 1 + AFTER).min(around.end).max(at + 1);
    at.saturating_sub(BEFORE).max(around.start)..end
}

/// The message of the failure on line `at` of `texts`, the same for each test that hits it,
/// and the test that line names. Rust names a panicking test's thread (see [`panic_place`]),
/// and a line that ends with a colon says the rest on the next line.
fn message(texts: &[String], at: usize) -> (String, Option<String>) {
    let text = &texts[at];
    let (mut message, name) = match panic_place(text) {
        Some((thread, place)) => {
            let test = Some(thread).filter(|thread| !["main", "<unnamed>"].contains(thread));
            (format!("panicked at {place}"), test.map(str::to_owned))
        }
        None => (text.clone(), None),
    };
    if message.ends_with(':')
        && let Some(next) = texts.get(at + 1).filter(|next| !next.is_empty())
    {
        message = format!("{message} {next}");
    }
    (message, name)
}

/// The thread and the place of a Rust panic's line,
/// `thread 'tests::adds' panicked at src/lib.rs:10:5:`, or of one that names the thread's ID
/// too, as newer Rust does: `thread 'tests::adds' (4012) panicked at src/lib.rs:10:5:`.
fn panic_place(text: &str) -> Option<(&str, &str)> {
    let (thread, rest) = text.strip_prefix("thread '")?.split_once("' ")?;
    let rest = match rest
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(") "))
    {
        Some((id, after)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => after,
        _ => rest,
    };
    Some((thread, rest.strip_prefix("panicked at ")?))
}

/// The test named by the nearest of `lines` that starts a test's failure: cargo's
/// `---- tests::adds stdout ----`, Playwright's and Mocha's `1) adds.spec.ts:3:1 › adds ───`,
/// Jest's `● adds`, TAP's `not ok 1 - adds` or pytest's `____ test_adds ____`.
fn test_name(lines: &[String]) -> Option<String> {
    lines.iter().rev().find_map(|text| {
        let name = if let Some(rest) = text.strip_prefix("---- ") {
            rest.strip_suffix(" stdout ----")?
        } else if let Some(rest) = text.strip_prefix("● ") {
            rest
        } else if let Some(rest) = text.strip_prefix("not ok ") {
            rest.split_once(" - ")?.1
        } else if text.starts_with("___") && text.ends_with("___") {
            text.trim_matches('_')
        } else {
            let unnumbered = text.trim_start_matches(|c: char| c.is_ascii_digit());
            if unnumbered.len() == text.len() {
                return None;
            }
            unnumbered.strip_prefix(") ")?.trim_end_matches(['─', ' '])
        };
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_owned())
    })
}

/// The note after a failure whose message later lines repeat: "[198 tests failed with this
/// same error: a; b; c; and 195 more]", counting each test once, then how often the log has it
/// when that is more, as when a test was retried ("; the log has it 594 times"). When it names
/// no test, how often the log has it.
fn note(failure: &Failure) -> String {
    let count = number(failure.count);
    if failure.names.is_empty() {
        return format!("[The log has this same error {count} times]");
    }
    let tests = failure.tests.len();
    let mut names = failure.names.join("; ");
    let more = tests - failure.names.len();
    if more > 0 {
        write!(names, "; and {} more", number(more)).expect("writing to a String");
    }
    if failure.count > tests {
        write!(names, "; the log has it {count} times").expect("writing to a String");
    }
    format!(
        "[{} failed with this same error: {names}]",
        counted(tests, "test")
    )
}

/// A log line's own text, trimmed, without its colors or what CI puts before it: GitHub's
/// job and step and an Azure Pipelines task's name (each before a tab), and the time.
pub(crate) fn own_text(line: &str) -> String {
    let plain = without_colors(line);
    let line = plain.trim_start_matches('\u{feff}');
    let mut rest = line;
    for _ in 0..3 {
        let (word, text) = rest.split_once(' ').unwrap_or((rest, ""));
        if is_time(word) {
            return text.trim().to_owned();
        }
        match rest.split_once('\t') {
            Some((_, after)) => rest = after,
            None => break,
        }
    }
    line.trim().to_owned()
}

/// Whether `word` is a time as CI puts it before a log line: `2026-12-08T10:01:30.1234567Z`.
fn is_time(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[10] == b'T'
        && word.ends_with('Z')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_digit() || b"-:.TZ".contains(byte))
}

/// Strip colors before redaction: a color code can split a token or hide its word boundary.
pub(super) fn redacted_log(log: &str) -> String {
    crate::redact::redact(&without_colors(log)).0
}

/// Remove complete terminal sequences, raw or in `gh`'s caret notation. Raw ones can be of any
/// common kind. Caret notation can also be ordinary text, like `^[[a-z]`, so without parameters
/// recognize only its reset, cursor movement and erase codes.
fn without_colors(text: &str) -> Cow<'_, str> {
    static COLORS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            // CSI: colors, cursor movement and erasing.
            r"\x1b\[[0-?]*[ -/]*[@-~]",
            // OSC, such as a link or a window title, ended by BEL or `ESC \`.
            r"|\x1b\][^\x07\x1b\r\n]*(?:\x07|\x1b\\)",
            // A character set, such as the `ESC ( B` of `tput sgr0`.
            r"|\x1b[()*+][0-~]",
            // Keypad modes, saving or restoring the cursor, line moves and a full reset.
            r"|\x1b[=>78DEHMc]",
            r"|\^\[\[(?:\??[0-9;]+[A-Za-z]|[A-DHJKm])",
        ))
        .expect("valid regex")
    });
    COLORS.replace_all(text, "")
}

/// `n` with its thousands separated by commas.
fn number(n: usize) -> String {
    crate::llm::thousands(n as u64)
}

/// `n` `what`s: "1 line", "9,936 lines".
pub(super) fn counted(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        _ => format!("{} {what}s", number(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::{CiLog, FailedCheck};

    const SEED_ERROR: &str = "Error: POST /api/plans: 400 the plan was not started: step \
                              add-session-store: verify= with the folder's own checks needs \
                              full access";
    const SIZE_ERROR: &str = "Error: 11 px drawn at 1.03× is 11.3 px";
    const ADDR_IN_USE: &str = "called `Result::unwrap()` on an `Err` value: Os { code: 98, \
                               kind: AddrInUse, message: \"Address already in use\" }";

    #[test]
    fn log_lines_lose_both_raw_and_caret_escape_sequences() {
        for line in [
            "\x1b[36;1mset -o pipefail\x1b[0m",
            "^[[36;1mset -o pipefail^[[0m",
            "^[[?25l\x1b[36;1mset -o pipefail^[[m\x1b[?25h",
            "\x1b[38:5:196mset -o\x1b[4:3m pipefail\x1b[0 q",
            "\x1b7\x1b=\x1b)0set -o pipefail\x1b(B\x1b[m\x1b>\x1b8",
            "\x1b]0;a title\x07set -o \x1b]8;;https://example.com/a\x1b\\pipefail\x1b]8;;\x1b\\",
        ] {
            assert_eq!(without_colors(line), "set -o pipefail");
        }
    }

    #[test]
    fn incomplete_or_invalid_sequences_stay_in_the_log_line() {
        for line in [
            "^[",
            "^[[",
            "^[[36;1",
            "^[[1; text",
            "^[[3:4m",
            "pattern ^[[a-z] and x^2",
            "\x1b plain text",
            "\x1b[36;1\nnext line",
            "\x1b]8;;https://example.com/a\nnext line\x07",
        ] {
            assert_eq!(without_colors(line), line);
        }
    }

    #[test]
    fn caret_colors_do_not_change_the_test_named_by_a_failure() {
        let plain = "test tests::adds ... FAILED";
        let colored = "test ^[[36mtests::adds^[[0m ... ^[[31mFAILED^[[0m";
        assert_eq!(excerpt(colored).text, format!("{plain}\n"));
        assert_eq!(
            super::super::failed_test(&own_text(colored)),
            Some(("tests::adds".to_owned(), false))
        );

        let failures = failures(&["^[[36m---- tests::adds stdout ----^[[0m", "Error: mismatch"]);
        assert_eq!(failures[0].names, ["tests::adds"]);
    }

    #[test]
    fn raw_escapes_do_not_change_the_test_named_by_a_failure() {
        for colored in [
            "test serves_pages ... \x1b[38:5:196mFAILED\x1b[0m",
            "test serves_pages ... \x1b[31mFAILED\x1b(B\x1b[m",
            "test \x1b]8;;https://example.com/a\x1b\\serves_pages\x1b]8;;\x1b\\ ... FAILED",
        ] {
            assert_eq!(excerpt(colored).text, "test serves_pages ... FAILED\n");
            assert_eq!(
                super::super::failed_test(&own_text(colored)),
                Some(("serves_pages".to_owned(), false))
            );
        }
    }

    /// `lines` as `gh run view --log-failed` gives a GitHub Actions job's log: each after the
    /// job, its step and the time.
    fn job_log(job: &str, step: &str, lines: &[String]) -> String {
        let mut log = String::new();
        for (i, line) in lines.iter().enumerate() {
            let (minute, second) = (i / 60 % 60, i % 60);
            let time = format!("2026-12-08T10:{minute:02}:{second:02}.1234567Z");
            writeln!(log, "{job}\t{step}\t{time} {line}").unwrap();
        }
        log
    }

    /// The log's lines an excerpt shows, the lines its gaps say they leave out, and its notes.
    fn tally(text: &str) -> (usize, usize, Vec<&str>) {
        let (mut shown, mut left_out, mut notes) = (0, 0, Vec::new());
        for line in text.lines() {
            let gap = line
                .strip_prefix("[… ")
                .and_then(|rest| rest.strip_suffix(" lines left out …]"));
            if let Some(gap) = gap {
                left_out += gap.replace(',', "").parse::<usize>().unwrap();
            } else if line.starts_with('[') && line.contains(" same error") {
                notes.push(line);
            } else {
                shown += 1;
            }
        }
        (shown, left_out, notes)
    }

    /// The last `count` lines of `log`.
    fn last_lines(log: &str, count: usize) -> String {
        let lines: Vec<&str> = log.lines().collect();
        let mut last = lines[lines.len() - count..].join("\n");
        last.push('\n');
        last
    }

    /// A Playwright run in which 198 screen tests fail with [`SEED_ERROR`] and two text size
    /// tests with [`SIZE_ERROR`], and 49 pass, ending with the list of the 200 that failed.
    fn playwright_run() -> Vec<String> {
        let mut lines = vec!["Running 249 tests using 4 workers".to_owned()];
        for i in 1..=249 {
            let mark = if i <= 200 { '✘' } else { '✓' };
            lines.push(format!("  {mark}  {i} {} (1.2s)", playwright_test(i)));
        }
        for i in 1..=200 {
            let error = if i <= 198 { SEED_ERROR } else { SIZE_ERROR };
            lines.push(String::new());
            lines.push(format!("  {i}) {} ──────────", playwright_test(i)));
            lines.push(String::new());
            lines.push(format!("    {error}"));
            lines.extend(
                [
                    "",
                    "       at e2e/agent/seed.mjs:34",
                    "",
                    "      32 |   if (!res.ok) {",
                    "      33 |     const body = await res.text();",
                    "    > 34 |     throw new Error(`POST ${path}: ${res.status} ${body}`);",
                    "         |           ^",
                    "      35 |   }",
                    "",
                    "        at post (/home/runner/work/app/app/e2e/agent/seed.mjs:34:11)",
                    "        at seed (/home/runner/work/app/app/e2e/agent/seed.mjs:80:3)",
                ]
                .map(str::to_owned),
            );
        }
        lines.push(String::new());
        lines.push("  200 failed".to_owned());
        for i in 1..=200 {
            lines.push(format!("    {} ──────────", playwright_test(i)));
        }
        lines.push("  49 passed (3.1m)".to_owned());
        lines.push("##[error]Process completed with exit code 1.".to_owned());
        lines
    }

    /// The name of test `i` of [`playwright_run`].
    fn playwright_test(i: usize) -> String {
        match i {
            1..=198 => format!(
                "[light] › tests/screens.spec.mjs:24:9 › Screen {i} › 1024 px › has no UX failures"
            ),
            199..=200 => format!("[light] › tests/self.spec.mjs:10:5 › text size › case {i}"),
            _ => format!("[light] › tests/fine.spec.mjs:5:1 › passes {i}"),
        }
    }

    /// A `cargo test` run in which three of its library's 600 tests fail with the same panic
    /// and one with another, then its 900 integration tests pass, and cargo sums up.
    fn cargo_run() -> Vec<String> {
        let mut lines: Vec<String> = [
            "     Running unittests src/lib.rs (target/debug/deps/app-0123456789abcdef)",
            "",
            "running 600 tests",
        ]
        .map(str::to_owned)
        .to_vec();
        for i in 0..600 {
            lines.push(match CARGO_FAILURES.iter().find(|(at, _)| *at == i) {
                Some((_, name)) => format!("test {name} ... FAILED"),
                None => format!("test app::tests::case_{i} ... ok"),
            });
        }
        lines.extend(["", "failures:", ""].map(str::to_owned));
        for (_, name) in &CARGO_FAILURES[..3] {
            lines.extend([
                format!("---- {name} stdout ----"),
                format!("thread '{name}' panicked at src/server.rs:88:10:"),
                ADDR_IN_USE.to_owned(),
                String::new(),
            ]);
        }
        lines.extend(
            [
                "---- plan::tests::parses stdout ----",
                "thread 'plan::tests::parses' panicked at src/plan.rs:120:5:",
                "assertion `left == right` failed",
                "  left: 1",
                " right: 2",
                "",
                "",
                "failures:",
                "    plan::tests::parses",
                "    server::tests::binds",
                "    server::tests::listens",
                "    server::tests::serves",
                "",
                "test result: FAILED. 596 passed; 4 failed; 0 ignored; 0 measured; 0 filtered out; \
                 finished in 2.31s",
                "",
                "     Running tests/agents.rs (target/debug/deps/agents-0123456789abcdef)",
                "",
                "running 900 tests",
            ]
            .map(str::to_owned),
        );
        lines.extend((0..900).map(|i| format!("test agents::case_{i} ... ok")));
        lines.extend(
            [
                "",
                "test result: ok. 900 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; \
                 finished in 41.02s",
                "",
                "error: 1 target failed:",
                "    `--lib`",
                "##[error]Process completed with exit code 101.",
            ]
            .map(str::to_owned),
        );
        lines
    }

    /// The tests that fail in [`cargo_run`], by their place in its library's tests.
    const CARGO_FAILURES: [(usize, &str); 4] = [
        (100, "server::tests::binds"),
        (250, "server::tests::listens"),
        (400, "server::tests::serves"),
        (550, "plan::tests::parses"),
    ];

    /// `run` as newer Rust prints it, with each panicking thread's ID after its name:
    /// `thread 'server::tests::binds' (4012) panicked at src/server.rs:88:10:`.
    fn with_thread_ids(run: &[String]) -> Vec<String> {
        run.iter()
            .enumerate()
            .map(|(i, line)| {
                line.replace("' panicked at ", &format!("' ({}) panicked at ", 4000 + i))
            })
            .collect()
    }

    /// Issue #1657: a log of up to 400 lines is shown whole, redacted. One line more, and the
    /// round shows an excerpt that ends with the log's last 200 lines and says how many lines
    /// it leaves out before them.
    #[test]
    fn a_short_log_is_shown_whole_and_redacted() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let log = format!(
            "test tests::adds ... FAILED\npushing with {token}\nerror: test failed, to rerun \
             pass `--lib`\n"
        );
        let short = excerpt(&log);
        assert_eq!(
            short.text,
            "test tests::adds ... FAILED\npushing with [REDACTED:github-token]\nerror: test \
             failed, to rerun pass `--lib`\n"
        );
        assert_eq!(short.holds, "Log (all 3 lines)");

        let colored = excerpt(&format!("pushing with ^[[36m{token}^[[0m\n"));
        assert_eq!(colored.text, "pushing with [REDACTED:github-token]\n");
        assert_eq!(colored.log, colored.text);

        let lines: Vec<String> = (1..=400).map(|i| format!("line {i}")).collect();
        let whole = excerpt(&lines.join("\n"));
        assert_eq!(whole.text, format!("{}\n", lines.join("\n")));
        assert_eq!(whole.holds, "Log (all 400 lines)");
        let longer = excerpt(&format!("{}\nline 401", lines.join("\n")));
        let kept: Vec<String> = (202..=401).map(|i| format!("line {i}\n")).collect();
        assert_eq!(
            longer.text,
            format!("[… 201 lines left out …]\n{}", kept.concat())
        );
        assert_eq!(
            longer.holds,
            "Log (an excerpt of its 401 lines: its last 200 lines; no line before them shows an \
             error)"
        );
    }

    /// Issue #1657: of a long Playwright log whose last lines only list the tests that failed,
    /// the excerpt shows each error once, in log order, with the lines around it: the test it
    /// failed first before it, and a note after it that says how many tests failed with it and
    /// names the first three. Then it shows the log's last lines. Each gap says how many lines
    /// it leaves out, and it stays within 400 lines. The round's prompt says what it holds.
    #[test]
    fn a_long_playwright_log_shows_each_error_once_with_its_tests_then_its_last_lines() {
        let run = playwright_run();
        let log = job_log("ux", "Run npx playwright test", &run);
        let excerpt = excerpt(&log);
        let text = &excerpt.text;
        assert!(text.lines().count() <= EXCERPT_LINES, "{text}");
        assert_eq!(text.matches(SEED_ERROR).count(), 1, "{text}");
        assert_eq!(text.matches(SIZE_ERROR).count(), 1, "{text}");
        let notes = [
            format!(
                "[198 tests failed with this same error: {}; {}; {}; and 195 more]",
                playwright_test(1),
                playwright_test(2),
                playwright_test(3)
            ),
            format!(
                "[2 tests failed with this same error: {}; {}]",
                playwright_test(199),
                playwright_test(200)
            ),
        ];
        let (shown, left_out, said) = tally(text);
        assert_eq!(said, notes);
        assert_eq!(shown + left_out, run.len());
        let at = |part: &str| {
            text.find(part)
                .unwrap_or_else(|| panic!("no {part}: {text}"))
        };
        let first = at(&format!("  1) {} ───", playwright_test(1)));
        assert!(first < at(SEED_ERROR) && at(SEED_ERROR) < at(&notes[0]));
        let size = at(&format!("  199) {} ───", playwright_test(199)));
        assert!(at(&notes[0]) < size && size < at(SIZE_ERROR));
        assert!(at(SIZE_ERROR) < at(&notes[1]));
        assert!(text.ends_with(&last_lines(&log, LAST_LINES)), "{text}");
        assert_eq!(
            excerpt.holds,
            "Log (an excerpt of its 3,454 lines: its first 2 different error lines with the \
             lines around them, then its last 200 lines)"
        );

        let read = CiLog::read(&log, "the failed job's log", 1);
        assert_eq!((&read.text, &read.holds), (text, &excerpt.holds));
        let prompt = FailedCheck::named("ux").prompt(&read, &[], "");
        let shows = format!(
            "Failed job: ux\n\n{}:\n[… 251 lines left out …]\n",
            read.holds
        );
        assert!(prompt.contains(&shows), "{prompt}");
        assert!(!prompt.contains("Log (last 200 lines)"), "{prompt}");
    }

    /// Issue #1657: of a long `cargo test` log, the excerpt keeps the `test ... FAILED` line of
    /// each failed test, which cargo prints long before the log's end, and shows each panic
    /// once: a panic three tests hit with a note naming them, and the other one, whether or not
    /// Rust names each panicking thread's ID. Then it shows the log's last lines, where cargo
    /// sums up.
    #[test]
    fn a_long_cargo_test_log_keeps_its_failed_tests_and_shows_each_panic_once() {
        let named = cargo_run();
        for run in [with_thread_ids(&named), named] {
            let log = job_log("test", "Run cargo test", &run);
            let excerpt = excerpt(&log);
            let text = &excerpt.text;
            assert!(text.lines().count() <= EXCERPT_LINES, "{text}");
            for (_, name) in CARGO_FAILURES {
                assert!(
                    text.contains(&format!(" test {name} ... FAILED\n")),
                    "{text}"
                );
            }
            assert_eq!(text.matches(ADDR_IN_USE).count(), 1, "{text}");
            let note = "[3 tests failed with this same error: server::tests::binds; \
                        server::tests::listens; server::tests::serves]";
            let (shown, left_out, notes) = tally(text);
            assert_eq!(notes, [note], "{text}");
            assert_eq!(shown + left_out, run.len());
            let at = |part: &str| {
                text.find(part)
                    .unwrap_or_else(|| panic!("no {part}: {text}"))
            };
            assert!(at("thread 'server::tests::binds'") < at(ADDR_IN_USE));
            assert!(at(ADDR_IN_USE) < at(note));
            assert!(at(note) < at("thread 'plan::tests::parses'"));
            assert!(at("assertion `left == right` failed") < at("test result: FAILED. 596 passed"));
            assert!(!text.contains("thread 'server::tests::listens'"), "{text}");
            assert!(text.ends_with(&last_lines(&log, LAST_LINES)), "{text}");
            assert!(text.contains(" error: 1 target failed:\n"), "{text}");
            assert_eq!(
                excerpt.holds,
                "Log (an excerpt of its 1,542 lines: its first 7 different error lines with the \
                 lines around them, then its last 200 lines)"
            );
        }
    }

    /// Issue #1657: a note counts each test that hit an error once, and says how many times the
    /// log has the error when that is more, as when tests are retried: Playwright's
    /// `Retry #1` names no test, and cargo nextest's retry of a test panics on its thread again.
    #[test]
    fn a_note_counts_a_retried_test_once_and_says_how_often_the_log_has_its_error() {
        let mut lines: Vec<String> = (0..300).map(|i| format!("build line {i}")).collect();
        for i in 1..=3 {
            lines.extend([
                format!("  {i}) {} ──────────", playwright_test(i)),
                format!("    {SEED_ERROR}"),
                "    Retry #1 ──────────".to_owned(),
                format!("    {SEED_ERROR}"),
            ]);
        }
        for _ in 0..2 {
            lines.extend([
                "---- server::tests::binds stdout ----".to_owned(),
                "thread 'server::tests::binds' panicked at src/server.rs:88:10:".to_owned(),
                ADDR_IN_USE.to_owned(),
                String::new(),
            ]);
        }
        lines.extend((0..200).map(|i| format!("summary line {i}")));
        let excerpt = excerpt(&lines.join("\n"));
        let (_, _, notes) = tally(&excerpt.text);
        let seed = format!(
            "[3 tests failed with this same error: {}; {}; {}; the log has it 6 times]",
            playwright_test(1),
            playwright_test(2),
            playwright_test(3)
        );
        let panic = "[1 test failed with this same error: server::tests::binds; the log has it 2 \
                     times]";
        assert_eq!(notes, [seed.as_str(), panic], "{}", excerpt.text);
    }

    /// Issue #1657: however many different errors a log has, its excerpt stays within 400
    /// lines: it shows the first that fit, and says how many more it leaves out.
    #[test]
    fn an_excerpt_shows_the_first_errors_that_fit_and_says_how_many_it_leaves_out() {
        let mut lines = Vec::new();
        for i in 0..100 {
            lines.push(format!("Error: case {i} failed"));
            lines.extend((0..20).map(|j| format!("  detail {j} of case {i}")));
        }
        lines.extend((0..200).map(|i| format!("summary line {i}")));
        let excerpt = excerpt(&lines.join("\n"));
        let text = &excerpt.text;
        assert!(text.lines().count() <= EXCERPT_LINES, "{text}");
        assert!(text.contains("Error: case 11 failed\n"), "{text}");
        assert!(!text.contains("Error: case 12 failed"), "{text}");
        let (shown, left_out, notes) = tally(text);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(shown + left_out, lines.len());
        assert_eq!(
            excerpt.holds,
            "Log (an excerpt of its 2,300 lines: its first 12 different error lines with the \
             lines around them, then its last 200 lines; 88 more different error lines before \
             them aren't shown)"
        );
    }
}
