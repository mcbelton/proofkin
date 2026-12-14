//! What the drafter makes of a draft besides checking it (#2277): the gaps that send it back to
//! the model once ([`gaps`]: no claims, a placeholder), and what it fixes without the model
//! before the draft is returned: option-shaped words in a step's text put in backticks, found as
//! the plan check's warning finds them ([`options_in_backticks`]), and the placeholders left
//! taken out of the plan's text ([`without_placeholders`]), each asked of the owner instead, but
//! for one under **Not included**, which is dropped with its part when nothing else is left.
//!
//! A placeholder is `to confirm`, `to be confirmed`, `TBD` or `TBC` standing in for a value: on
//! its own, in emphasis (`*to confirm*`) or in brackets, at the end of its line, after nothing
//! but the line's start, a list marker or a separator (`Impact: *to confirm*`); one in brackets
//! may follow words (`The release date (TBD)`). The same words inside a sentence, in backticks
//! or in quotes are text, such as a plan's own words about placeholders.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::plan::{Plan, continuation_after, is_option, step_text_at};
use crate::team::{clip, one_line};

/// What a draft without claims is told when it goes back to the model.
pub(super) const NO_CLAIMS: &str = "it has no claims: write `claim:` lines for what must be \
    true when the work is done, each proven by a step's checks (`verify=` with `claims=`) or a \
    sign-off (`approve` with `claims=`)";

/// The words of a placeholder (where nothing but its emphasis or a non-word joins them, see
/// [`placeholder`]).
static PHRASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:to be confirmed|to confirm|tbd|tbc)").expect("a valid pattern")
});

/// Where a line of plan text is, as what a placeholder on it is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// The `about:` line: the plan's summary.
    Summary,
    /// A line of the plan's description, in the part with this heading (none: before the first).
    Description(Option<String>),
    Claim(String),
    Step(String),
    /// A comment, a setting or a blank line.
    Other,
}

impl Place {
    /// Where it is, in words that follow "a placeholder".
    fn words(&self) -> String {
        match self {
            Place::Summary => "in its summary (`about:`)".to_owned(),
            Place::Description(Some(part)) => format!("under **{part}** in its description"),
            Place::Description(None) => "in its description".to_owned(),
            Place::Claim(id) => format!("in claim {id}"),
            Place::Step(id) => format!("in step {id}'s text"),
            Place::Other => "in a line of its own".to_owned(),
        }
    }

    /// Where it is, as a question to the owner starts.
    fn named(&self) -> String {
        match self {
            Place::Summary => "The plan's summary".to_owned(),
            Place::Description(Some(part)) => format!("The plan's description, under {part}"),
            Place::Description(None) => "The plan's description".to_owned(),
            Place::Claim(id) => format!("Claim {id}"),
            Place::Step(id) => format!("Step {id}"),
            Place::Other => "The plan".to_owned(),
        }
    }

    /// Whether it is in the description's **Not included** part.
    fn not_included(&self) -> bool {
        matches!(self, Place::Description(Some(part)) if part.eq_ignore_ascii_case("not included"))
    }

    fn in_description(&self) -> bool {
        matches!(self, Place::Summary | Place::Description(_))
    }
}

/// What sends plan `text` back to the model once (#2277): it has no claims, and each
/// placeholder in it, with what to write instead.
pub(super) fn gaps(text: &str) -> Vec<String> {
    let mut gaps = Vec::new();
    if !has_claims(text) {
        gaps.push(NO_CLAIMS.to_owned());
    }
    let lines: Vec<&str> = text.lines().collect();
    let places = places(&lines);
    for (line, place) in lines.iter().zip(&places) {
        let Some(found) = placeholder(line) else {
            continue;
        };
        let what = &line[found];
        gaps.push(if place.not_included() {
            format!(
                "a placeholder ({what}) {}: list there the concrete things the goal names as \
                 left out, or leave the part out",
                place.words()
            )
        } else {
            format!(
                "a placeholder ({what}) {}: write there what the goal, the issue or the owner's \
                 decisions say; if none of them settles it, leave it out of the plan and ask the \
                 owner in the questions block",
                place.words()
            )
        });
    }
    gaps
}

/// Whether plan `text` has a `claim:` line.
pub(super) fn has_claims(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with("claim:"))
}

/// Whether plan `text` has a placeholder.
#[cfg(test)]
pub(super) fn has_placeholder(text: &str) -> bool {
    text.lines().any(|line| placeholder(line).is_some())
}

/// Plan `text` with each word of its steps' text that the plan check reads as an option
/// (`attempts=3.`, `model=.`) put in backticks, so it reads as an example: the words the check's
/// warning finds, outside code spans, in a step's text on its line and the lines under it.
/// Sentence punctuation after such a word stays outside where what is left is still one. A
/// step's options, and text in backticks already, stay as they are.
pub(super) fn options_in_backticks(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    for (at, next) in blocks(&lines) {
        if lines[at].trim_start().starts_with("about:") {
            continue;
        }
        // Its text: on its line after its options, then each line under it.
        let start = step_text_at(lines[at]);
        let mut prose = start.map_or("", |start| &lines[at][start..]).to_owned();
        for line in &lines[at + 1..next] {
            prose.push('\n');
            prose.push_str(line);
        }
        let ticked = ticked(&prose);
        if ticked == prose {
            continue;
        }
        let mut parts = ticked.split('\n');
        let first = parts.next().unwrap_or_default();
        if let Some(start) = start {
            out[at] = format!("{}{first}", &lines[at][..start]);
        }
        for (line, part) in out[at + 1..next].iter_mut().zip(parts) {
            *line = part.to_owned();
        }
    }
    rejoined(out.into_iter().map(Some), text)
}

/// Plan `text` with `attempts=2` on each review step ([`Step::is_review`]) that has checks
/// and no `attempts=` (#2490), before its task text: a whole-change review often passes its
/// model's hour, and its work then goes on in another attempt. A plan that doesn't parse is
/// left as it is.
///
/// [`Step::is_review`]: crate::plan::Step::is_review
pub(super) fn review_attempts(text: &str) -> String {
    let Ok(plan) = Plan::parse(text) else {
        return text.to_owned();
    };
    let reviews: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|s| s.is_review() && !s.checks.is_empty() && s.attempts.is_none())
        .map(|s| s.id.as_str())
        .collect();
    if reviews.is_empty() {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    for (at, _) in blocks(&lines) {
        let line = lines[at];
        if !reviews.contains(line.split_whitespace().next().unwrap_or_default()) {
            continue;
        }
        out[at] = match step_text_at(line) {
            Some(start) => format!("{}attempts=2 {}", &line[..start], &line[start..]),
            None => format!("{} attempts=2", line.trim_end()),
        };
    }
    rejoined(out.into_iter().map(Some), text)
}

/// The steps and the description of plan `lines`, as the parser reads them: each line that
/// starts one (a step's, or `about:`), and the index of the first line after those under it.
pub(super) fn blocks(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        let at = n;
        n += 1;
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        if first.contains(':') && !line.starts_with("about:") {
            continue;
        }
        n = continuation_after(lines, at).1;
        found.push((at, n));
    }
    found
}

/// `prose` with each word outside its code spans that is an option (see [`is_option`]) in
/// backticks. As the plan check reads it, a code span (a run of backticks, closed by a run of
/// the same length; an unclosed one quotes to the end) parts words, and stays as it is.
fn ticked(prose: &str) -> String {
    let mut out = String::with_capacity(prose.len() + 8);
    let mut word = String::new();
    let mut rest = prose;
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            tick(&mut word, &mut out);
            let open = rest.len() - rest.trim_start_matches('`').len();
            let end = closing(rest, open).unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if c.is_whitespace() {
            tick(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    tick(&mut word, &mut out);
    out
}

/// Where the code span `text` starts with, opened by `open` backticks, ends (after its closing
/// run); none when it isn't closed.
fn closing(text: &str, open: usize) -> Option<usize> {
    let mut at = open;
    while let Some(found) = text[at..].find('`') {
        let start = at + found;
        let run = text[start..].len() - text[start..].trim_start_matches('`').len();
        if run == open {
            return Some(start + run);
        }
        at = start + run;
    }
    None
}

/// Writes `word` to `out`, in backticks if it is an option, and empties it.
fn tick(word: &mut String, out: &mut String) {
    if is_option(word) {
        let kept = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let inner = if kept.len() < word.len() && is_option(kept) {
            kept
        } else {
            word.as_str()
        };
        out.push('`');
        out.push_str(inner);
        out.push('`');
        out.push_str(&word[inner.len()..]);
    } else {
        out.push_str(word);
    }
    word.clear();
}

/// Plan `text` without its placeholders, and the questions they leave for the owner (#2277).
/// One under the description's **Not included** is dropped, and the part with it when nothing
/// else is left there. Any other is taken out of the text, with its line when nothing else is
/// left on it (but a step's or a claim's), and its part when that is left empty; the owner is
/// asked what goes there.
pub(super) fn without_placeholders(text: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let places = places(&lines);
    let mut out: Vec<Option<String>> = lines.iter().map(|line| Some((*line).to_owned())).collect();
    let mut questions = Vec::new();
    let mut emptied = BTreeSet::new();
    for (n, line) in lines.iter().enumerate() {
        let Some(found) = placeholder(line) else {
            continue;
        };
        let place = &places[n];
        if !place.not_included() {
            let shown = format!("{}…{}", &line[..found.start], &line[found.end..]);
            questions.push(question(place, &shown));
        }
        let left = cut(line, found);
        let keep = match place {
            Place::Step(_) | Place::Claim(_) | Place::Summary => true,
            _ => heading(&left).is_some() || !says_nothing(&left),
        };
        out[n] = keep.then_some(left);
        if place.in_description() {
            emptied.insert(n);
        }
    }
    drop_empty_parts(&lines, &places, &mut out, &emptied);
    (rejoined(out.into_iter(), text), questions)
}

/// Drops from `out` each part of a description that the placeholders taken out of lines
/// `emptied` left with nothing, its heading too, then the blank lines that leaves twice over or
/// at the description's ends, and the `about:` line when nothing at all is left of it.
fn drop_empty_parts(
    lines: &[&str],
    places: &[Place],
    out: &mut [Option<String>],
    emptied: &BTreeSet<usize>,
) {
    for (at, next) in blocks(lines) {
        if places[at] != Place::Summary || !(at..next).any(|n| emptied.contains(&n)) {
            continue;
        }
        let headings: Vec<usize> = (at + 1..next)
            .filter(|&n| out[n].as_deref().and_then(heading).is_some())
            .collect();
        for (i, &h) in headings.iter().enumerate() {
            let end = headings.get(i + 1).copied().unwrap_or(next);
            let touched = (h..end).any(|n| emptied.contains(&n));
            let inline = out[h]
                .as_deref()
                .and_then(heading)
                .is_some_and(|(_, rest)| !says_nothing(rest));
            let content =
                (h + 1..end).any(|n| out[n].as_deref().is_some_and(|l| !l.trim().is_empty()));
            if touched && !inline && !content {
                for line in &mut out[h..end] {
                    *line = None;
                }
            }
        }
        // One blank line between parts, none at either end of the description.
        let mut blank = true;
        for line in &mut out[at + 1..next] {
            match line.as_deref().map(str::trim) {
                Some("") if blank => *line = None,
                Some("") => blank = true,
                Some(_) => blank = false,
                None => {}
            }
        }
        if let Some(last) = (at + 1..next).rev().find(|&n| out[n].is_some())
            && out[last].as_deref().is_some_and(|l| l.trim().is_empty())
        {
            out[last] = None;
        }
        let summary = out[at]
            .as_deref()
            .map(|l| l.trim().trim_start_matches("about:").trim().is_empty());
        if summary == Some(true) && !(at + 1..next).any(|n| out[n].is_some()) {
            out[at] = None;
        }
    }
}

/// What the owner is asked of a placeholder at `place`, on a line that reads `shown` with an
/// ellipsis where it was.
fn question(place: &Place, shown: &str) -> String {
    let text = match place {
        Place::Summary => shown.trim().trim_start_matches("about:"),
        _ => heading(shown).map_or(shown, |(_, rest)| rest),
    };
    let text = clip(&one_line(without_marker(text.trim())), 160);
    let bare =
        text.trim_matches(|c: char| c == '…' || c.is_ascii_punctuation() || c.is_whitespace());
    if bare.is_empty() {
        format!("{}: what should it say?", place.named())
    } else {
        format!(
            "{}: what goes in place of the … in “{text}”?",
            place.named()
        )
    }
}

/// Where each line of plan `lines` is (see [`Place`]).
fn places(lines: &[&str]) -> Vec<Place> {
    let mut places = vec![Place::Other; lines.len()];
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        let at = n;
        n += 1;
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("claim:") {
            let id = rest.split_whitespace().next().unwrap_or_default();
            places[at] = Place::Claim(id.to_owned());
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        if first.contains(':') && !line.starts_with("about:") {
            continue;
        }
        n = continuation_after(lines, at).1;
        if line.starts_with("about:") {
            places[at] = Place::Summary;
            let mut part = None;
            for (under, place) in lines[at + 1..n].iter().zip(&mut places[at + 1..n]) {
                if let Some((name, _)) = heading(under) {
                    part = Some(name.to_owned());
                }
                *place = Place::Description(part.clone());
            }
        } else {
            for place in &mut places[at..n] {
                *place = Place::Step(first.to_owned());
            }
        }
    }
    places
}

/// The heading a line of a description starts with (`**Not included**`), and what follows it
/// on the line.
fn heading(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix("**")?;
    let (name, after) = rest.split_once("**")?;
    let name = name.trim().trim_end_matches(':').trim();
    let after = after.trim().trim_start_matches(':').trim();
    (!name.is_empty()).then_some((name, after))
}

/// Whether a line, once its placeholder is out, says nothing: nothing but a list marker, a
/// label (`Anything else:`), a comment's slashes or punctuation.
fn says_nothing(line: &str) -> bool {
    let line = line.trim();
    let text = without_marker(line.trim_start_matches("//").trim_start())
        .trim_end_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace());
    text.is_empty()
        || (line.ends_with(':') && !text.contains(':') && text.split_whitespace().count() <= 6)
}

/// `text` without the list marker it starts with (`- `, `* `, `+ `, `1. `).
fn without_marker(text: &str) -> &str {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    match text[digits..].strip_prefix(". ") {
        Some(rest) if digits > 0 => rest.trim_start(),
        _ => text,
    }
}

/// `line` without its placeholder at `found`, or the separator before it, keeping the sentence's
/// end after it where words are left before it.
fn cut(line: &str, found: Range<usize>) -> String {
    let before = line[..found.start]
        .trim_end()
        .trim_end_matches([',', ';', '—', '–'])
        .trim_end();
    let end = line[found.end..].trim();
    if before.ends_with(|c: char| c.is_alphanumeric() || c == ')') {
        format!("{before}{end}")
    } else {
        before.to_owned()
    }
}

/// The placeholder of `line`, by its byte range with its emphasis or brackets: it ends the line,
/// so a line has one at most.
fn placeholder(line: &str) -> Option<Range<usize>> {
    let quoted = quoted(line);
    let found = PHRASE.find_iter(line).last()?;
    if quoted.iter().any(|q| q.contains(&found.start())) {
        return None;
    }
    let (before, after) = (&line[..found.start()], &line[found.end()..]);
    // Whole words: emphasis (`_`) may touch them, a letter or a digit may not.
    let joined = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    if joined(before.chars().next_back()) || joined(after.chars().next()) {
        return None;
    }
    let wrapped = ["**", "__", "*", "_", "(", "["].into_iter().find(|open| {
        let close = match *open {
            "(" => ")",
            "[" => "]",
            same => same,
        };
        before.ends_with(open) && after.starts_with(close)
    });
    let words = found.as_str();
    if wrapped.is_none() && words.len() == 3 && words != words.to_ascii_uppercase() {
        return None;
    }
    let width = wrapped.map_or(0, str::len);
    let range = found.start() - width..found.end() + width;
    let ends = line[range.end..]
        .trim_matches(|c: char| c.is_whitespace() || ".,;:!?)]".contains(c))
        .is_empty();
    let lead = line[..range.start].trim();
    let alone = lead.is_empty()
        || lead.ends_with([':', ',', '(', '-', '–', '—', '*', '+'])
        || lead
            .strip_suffix('.')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let bracketed = matches!(wrapped, Some("(" | "["));
    (ends && (alone || bracketed)).then_some(range)
}

/// The byte ranges of `line` in code spans or double quotes, where a placeholder's words are
/// text.
fn quoted(line: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(c) = line[at..].chars().next() {
        let end = match c {
            '`' => {
                let open = line[at..].len() - line[at..].trim_start_matches('`').len();
                closing(&line[at..], open).map_or(line.len(), |end| at + end)
            }
            '"' | '“' => {
                let close = if c == '"' { '"' } else { '”' };
                let from = at + c.len_utf8();
                line[from..]
                    .find(close)
                    .map_or(line.len(), |i| from + i + close.len_utf8())
            }
            _ => {
                at += c.len_utf8();
                continue;
            }
        };
        spans.push(at..end);
        at = end;
    }
    spans
}

/// `lines` (each none where it was dropped) as plan text, ending in a newline where `text` did.
fn rejoined(lines: impl Iterator<Item = Option<String>>, text: &str) -> String {
    let mut out = lines.flatten().collect::<Vec<_>>().join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #2277: the placeholders a draft leaves are found where they stand in for a value,
    /// in emphasis, in brackets or on their own; the same words in a sentence, in backticks or in
    /// quotes are text.
    #[test]
    fn placeholders_are_found_where_they_stand_in_for_a_value_not_where_text_names_them() {
        for (line, placeholder_text) in [
            ("  *to confirm*", "*to confirm*"),
            ("  - Anything else: *to confirm*", "*to confirm*"),
            ("  **Impact**: _to be confirmed_.", "_to be confirmed_"),
            ("  - Timeout: 30 s, (to confirm)", "(to confirm)"),
            ("  - The release date (TBD)", "(TBD)"),
            ("  Owner: TBD", "TBD"),
            ("  1. to confirm", "to confirm"),
        ] {
            let found = placeholder(line).unwrap_or_else(|| panic!("{line:?}"));
            assert_eq!(&line[found], placeholder_text, "{line:?}");
        }
        for line in [
            "  Drafts come back with *to confirm* placeholders.",
            "  The drafter never writes `*to confirm*` in a plan.",
            "  It writes \"*to confirm*\" in Not included.",
            "  Ask the owner to confirm the release.",
            "  The tbd column",
            "fix @alice:app Remove the *to confirm* markers from the prompt",
        ] {
            assert_eq!(placeholder(line), None, "{line:?}");
        }
    }

    /// Issue #2277: option-shaped words in a step's text go in backticks, as the plan check's
    /// warning finds them; the step's options, text in backticks and lines that aren't a step's
    /// text stay as they are.
    #[test]
    fn option_shaped_words_in_a_steps_text_go_in_backticks_and_nothing_else_changes() {
        let text = "claim: C-1 It retries with attempts=3\n\
                    fix @alice:app verify=test attempts=2 Retry with attempts=3. and keep `model=x`\n  \
                      Then set model=. (as in issue=#4) and ``a `context=all` b``\n\
                    ship after fix pr @alice:app";
        assert_eq!(
            options_in_backticks(text),
            "claim: C-1 It retries with attempts=3\n\
             fix @alice:app verify=test attempts=2 Retry with `attempts=3`. and keep `model=x`\n  \
               Then set `model=.` (as in `issue=#4`) and ``a `context=all` b``\n\
             ship after fix pr @alice:app"
        );
    }
}
