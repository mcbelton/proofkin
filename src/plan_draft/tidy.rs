//! What the drafter makes of a draft besides checking it (#2277): the gaps that send it back to
//! the model once ([`gaps`]: no claims, a placeholder), and what it fixes without the model
//! before the draft is returned: option-shaped words in a step's text put in backticks, found as
//! the plan check's warning finds them ([`options_in_backticks`]), and the placeholders left
//! taken out of the plan's text ([`without_placeholders`]), each asked of the owner instead, but
//! for one under **Not included**, which is dropped with its part when nothing else is left.
//! A plan for a schedule (#4486, see [`super::scheduled`]) goes back for the claims and
//! sign-offs it has instead ([`schedule_gaps`]), and those left are taken out ([`for_schedule`]).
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

use super::decisions;
use crate::plan::{Plan, Target, ancestors, continuation_after, is_option, step_text_at};
use crate::team::{clip, one_line};

/// What a draft without claims is told when it goes back to the model.
pub(super) const NO_CLAIMS: &str = "it has no claims. The plan check passes it without them, but \
    nothing then says what must be true when the work is done: unless the plan is for a \
    schedule, write `claim:` lines for that, each proven by a step's checks (`verify=` with \
    `claims=`) or a sign-off (`approve` with `claims=`)";

/// What a draft for a schedule is told of its claims when it goes back to the model (#4486).
const SCHEDULE_CLAIMS: &str = "it is for a schedule and has claims: take out its `claim:` lines \
    and each `claims=`; the plan check passes it without them";

/// What a draft for a schedule is told of words that say the plan check requires claims.
const SCHEDULE_NOTE: &str = "it says that the plan check requires claims, which it doesn't: \
    take that out";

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
    gaps.extend(placeholder_gaps(text));
    gaps
}

/// What sends plan `text`, for a schedule, back to the model once (#4486): what
/// [`for_schedule`] would take out of it, words in it or in the `questions` asked with it that
/// say the plan check requires claims, and each placeholder in it.
pub(super) fn schedule_gaps(text: &str, questions: &[String]) -> Vec<String> {
    let mut gaps = Vec::new();
    let unclaimed = without_claims(text);
    if unclaimed != text {
        gaps.push(SCHEDULE_CLAIMS.to_owned());
    }
    let (_, signoffs) = without_signoffs(&unclaimed);
    if !signoffs.is_empty() {
        gaps.push(format!(
            "it is for a schedule and has sign-offs ({}): each run would wait there for a person \
             while the schedule skips its slots. Take them out, and have the steps after one run \
             `after` what it ran after",
            signoffs.join(", ")
        ));
    }
    if without_claim_notes(text) != text || questions.iter().any(|q| says_claims_required(q)) {
        gaps.push(SCHEDULE_NOTE.to_owned());
    }
    gaps.extend(placeholder_gaps(text));
    gaps
}

/// Each placeholder in plan `text`, with what to write instead.
fn placeholder_gaps(text: &str) -> Vec<String> {
    let mut gaps = Vec::new();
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

/// Plan `text`, for a schedule, without its claims, its sign-offs and any words that say the
/// plan check requires claims (#4486). A sign-off the plan needs stays (see [`needs_signoff`]).
pub(super) fn for_schedule(text: &str) -> String {
    without_signoffs(&without_claims(&without_claim_notes(text))).0
}

/// A `claims=` option of a step's line, with the space before it.
static CLAIMS_OPTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+claims?=\S*").expect("a valid pattern"));

/// Plan `text` without its `claim:` lines and its steps' `claims=`.
fn without_claims(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Option<String>> = lines.iter().map(|line| Some((*line).to_owned())).collect();
    for (line, place) in out.iter_mut().zip(places(&lines)) {
        if matches!(place, Place::Claim(_)) {
            *line = None;
        }
    }
    for (at, _) in blocks(&lines) {
        let line = lines[at];
        if line.trim_start().starts_with("about:") {
            continue;
        }
        let (options, task) = line.split_at(step_text_at(line).unwrap_or(line.len()));
        let options = CLAIMS_OPTION.replace_all(options, "");
        out[at] = Some(format!("{options}{task}"));
    }
    rejoined(out.into_iter(), text)
}

/// How a step's line starts: its name, the steps it runs `after`, and its kind or who runs it.
/// An `about:` line isn't one.
static STEP_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?<id>[^\s:]+)\s+(?<after>after\s+(?<deps>\S+)\s+)?(?<kind>\S+)")
        .expect("a valid pattern")
});

/// Plan `text` without its sign-offs but those it needs (see [`needs_signoff`]), and the names
/// of those taken out. What ran after one runs after what that one ran after.
fn without_signoffs(text: &str) -> (String, Vec<String>) {
    let mut text = text.to_owned();
    let mut removed = Vec::new();
    let mut from = 0;
    loop {
        let lines: Vec<&str> = text.lines().collect();
        let signoff = blocks(&lines).into_iter().find_map(|(at, next)| {
            let head = STEP_HEAD.captures(lines[at]).filter(|_| at >= from)?;
            (&head["kind"] == "approve").then(|| (at, next, head["id"].to_owned()))
        });
        let Some((at, next, id)) = signoff else {
            break;
        };
        let without = without_step(&text, at, next);
        if needs_signoff(&text, &without) {
            from = at + 1;
        } else {
            text = without;
            removed.push(id);
            from = at;
        }
    }
    (text, removed)
}

/// Plan `text` without the step on its lines `at..next`: what ran after it runs after what it
/// ran after.
fn without_step(text: &str, at: usize, next: usize) -> String {
    fn deps<'a>(head: &regex::Captures<'a>) -> Vec<&'a str> {
        let deps = head.name("deps").map_or("", |deps| deps.as_str());
        deps.split(',').filter(|dep| !dep.is_empty()).collect()
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Option<String>> = lines.iter().map(|line| Some((*line).to_owned())).collect();
    out[at..next].fill(None);
    let gone = STEP_HEAD.captures(lines[at]);
    let gone_id = gone.as_ref().map_or("", |gone| &gone["id"]);
    let before = gone.as_ref().map(deps).unwrap_or_default();
    for (n, _) in blocks(&lines).into_iter().filter(|(n, _)| *n != at) {
        let line = lines[n];
        let Some(head) = STEP_HEAD.captures(line) else {
            continue;
        };
        let waits_for = deps(&head);
        let Some(after) = head.name("after").filter(|_| waits_for.contains(&gone_id)) else {
            continue;
        };
        let mut left: Vec<&str> = Vec::new();
        for dep in waits_for {
            let own = [dep];
            let instead: &[&str] = if dep == gone_id { &before } else { &own };
            for &one in instead {
                if one != &head["id"] && !left.contains(&one) {
                    left.push(one);
                }
            }
        }
        let waits = if left.is_empty() {
            String::new()
        } else {
            format!("after {} ", left.join(","))
        };
        let (name, rest) = (&line[..after.start()], &line[after.end()..]);
        out[n] = Some(format!("{name}{waits}{rest}"));
    }
    rejoined(out.into_iter(), text)
}

/// Whether plan `text` needs the sign-off that `without` lacks: it has no other step, one makes
/// Microsoft 365 changes that no other sign-off of the owner's allows, or the plan check takes
/// the plan only with it.
fn needs_signoff(text: &str, without: &str) -> bool {
    let left = Plan::parse_lines(without).0;
    left.steps.is_empty()
        || changes_allowed(&Plan::parse_lines(text).0) > changes_allowed(&left)
        || (Plan::parse(text).is_ok() && Plan::parse(without).is_err())
}

/// How many steps of `plan` make the Microsoft 365 changes another proposes (`@workiq
/// apply=STEP`) with the owner's own sign-off in between, as the plan check wants, also in a
/// plan with other errors.
fn changes_allowed(plan: &Plan) -> usize {
    let me = Target::Peer("me".into());
    let allowed = |maker: &&crate::plan::Step| {
        let Some(proposer) = maker.applies_changes() else {
            return false;
        };
        let before = ancestors(plan, &maker.id);
        plan.steps.iter().any(|s| {
            s.approve
                && s.target == me
                && before.contains(&s.id)
                && ancestors(plan, &s.id).contains(proposer)
        })
    };
    plan.steps.iter().filter(allowed).count()
}

/// Words that say the plan check requires something, in either order.
static CHECK_REQUIRES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        \b(?: plan(?:['’]s)?[\s-]check(?:er)? | the\s+check(?:er)? | plan\s+format )\b .{0,60}?
            (?: \b(?: requires? | needs? | demands? | insists? | expects? | wants? | refuses
                    | rejects | fails\s+without | must\s+have )\b
                | (?: \bnot | n['’]t )\s+(?: accept | allow | pass | take )\b )
        | \b(?: required | needed | mandatory | necessary | demanded )\b .{0,40}
            \bplan(?:['’]s)?[\s-]check
        | \b(?: pass | satisfy | please )\b .{0,20} \bplan(?:['’]s)?[\s-]check",
    )
    .expect("a valid pattern")
});

/// Words that say something isn't required.
static NOT_REQUIRED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        (?: \bnot | n['’]t | \bnever | \bno\s+longer )\s+ (?: \w+\s+ )?
            (?: requir | need | demand | insist | expect | want | mandatory | necessary )
        | \b(?: requires? | needs? )\s+no\b
        | \bno\s+claims?\b
        | \boptional\b",
    )
    .expect("a valid pattern")
});

/// A plan's claims, or one by its usual name (`C-1`).
static CLAIM_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bclaims?\b|\bC-\d+\b").expect("a valid pattern"));

/// Whether the sentence `text` says that the plan check requires claims.
pub(super) fn says_claims_required(text: &str) -> bool {
    CLAIM_WORD.is_match(text) && CHECK_REQUIRES.is_match(text) && !NOT_REQUIRED.is_match(text)
}

/// Plan `text` without the sentences of its comments and its description that say the plan
/// check requires claims. The owner's decisions stay word for word.
fn without_claim_notes(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let places = places(&lines);
    let noted = |n: usize| {
        let line = lines[n].trim();
        let comment = line.starts_with("//") && !line.starts_with(decisions::PREFIX);
        !line.is_empty() && (places[n].in_description() || (places[n] == Place::Other && comment))
    };
    let mut out: Vec<Option<String>> = lines.iter().map(|line| Some((*line).to_owned())).collect();
    let mut emptied = BTreeSet::new();
    let mut n = 0;
    while n < lines.len() {
        let at = n;
        n += 1;
        if !noted(at) {
            continue;
        }
        let (lead, first) = lead(lines[at]);
        if first.is_empty() {
            continue;
        }
        let mut said = first.to_owned();
        while n < lines.len() && noted(n) && places[n] == places[at] && goes_on(&said, lines[n]) {
            said.push(' ');
            said.push_str(lines[n].trim().trim_start_matches("//").trim_start());
            n += 1;
        }
        let kept: String = sentences(&said, &['.', '!', '?'])
            .into_iter()
            .filter(|sentence| !says_claims_required(sentence))
            .collect();
        if kept == said {
            continue;
        }
        let kept = kept.trim();
        let stays =
            !kept.is_empty() || heading(lines[at]).is_some() || places[at] == Place::Summary;
        out[at] = stays.then(|| format!("{lead}{kept}").trim_end().to_owned());
        out[at + 1..n].fill(None);
        if places[at].in_description() {
            emptied.extend(at..n);
        }
    }
    drop_empty_parts(&lines, &places, &mut out, &emptied);
    rejoined(out.into_iter(), text)
}

/// Whether the sentence that `said` ends in goes on in the next line of its paragraph, `next`:
/// it has no end yet, and `next` starts neither a sentence, a heading nor a list item.
fn goes_on(said: &str, next: &str) -> bool {
    let next = next.trim().trim_start_matches("//").trim_start();
    !said.ends_with(['.', '!', '?', ':'])
        && !next.starts_with(char::is_uppercase)
        && heading(next).is_none()
        && without_marker(next).len() == next.len()
}

/// `line` split before what it says: after `about:`, a comment's slashes, a heading or a list
/// marker.
fn lead(line: &str) -> (&str, &str) {
    let line = line.trim_end();
    let text = line.trim_start();
    let said = if let Some(rest) = text.strip_prefix("about:") {
        rest.trim_start()
    } else if text.starts_with("//") {
        text.trim_start_matches("//").trim_start()
    } else if let Some((_, rest)) = heading(text) {
        rest
    } else {
        without_marker(text)
    };
    line.split_at(line.len() - said.len())
}

/// `text` split after each of `ends` that a space follows.
pub(super) fn sentences<'a>(text: &'a str, ends: &[char]) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut from = 0;
    for (at, c) in text.char_indices() {
        let next = at + c.len_utf8();
        if ends.contains(&c) && text[next..].starts_with(char::is_whitespace) {
            found.push(&text[from..next]);
            from = next;
        }
    }
    found.push(&text[from..]);
    found
}

/// `line` with an empty pair of quotes in place of each code span and double-quoted part.
pub(super) fn unquoted(line: &str) -> String {
    let mut out = String::new();
    let mut from = 0;
    for span in quoted(line) {
        out.push_str(&line[from..span.start]);
        out.push_str("\"\"");
        from = span.end;
    }
    out.push_str(&line[from..]);
    out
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
pub(super) fn rejoined(lines: impl Iterator<Item = Option<String>>, text: &str) -> String {
    let mut out = lines.flatten().collect::<Vec<_>>().join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #4486: a plan for a schedule loses its claims and its sign-offs, also several in a
    /// row, and what ran after one runs after what that one ran after. The words that say the
    /// plan check requires claims go too; its steps' text and the owner's decisions stay.
    #[test]
    fn a_plan_for_a_schedule_keeps_its_steps_in_order_without_claims_and_signoffs() {
        let plan = [
            "about: Triage new issues",
            "  **Why**",
            "  Nobody reads them at night. The plan check",
            "  requires claims, so it has one.",
            "",
            "  **Done when**",
            "  - Claims are needed to pass the plan check.",
            "// decision: the plan check requires claims",
            "// The plan check requires at least one claim.",
            "// Reads the oldest first",
            "claim: C-1 They are triaged",
            "start approve @me Start?",
            "read after start @alice:app verify=test claims=C-1 Read claims=C-9 and",
            "  claim: this line is the step's text",
            "look after start @alice:app Look",
            "ok after read,look approve @me claims=C-1 Go on?",
            "  Say why not.",
            "again after ok approve @bob Sure?",
            "post after again,read @alice:app claim=C-1 verify=test Post it",
            "",
        ]
        .join("\n");
        let clean = [
            "about: Triage new issues",
            "  **Why**",
            "  Nobody reads them at night.",
            "// decision: the plan check requires claims",
            "// Reads the oldest first",
            "read @alice:app verify=test Read claims=C-9 and",
            "  claim: this line is the step's text",
            "look @alice:app Look",
            "post after read,look @alice:app verify=test Post it",
            "",
        ]
        .join("\n");
        assert_eq!(for_schedule(&plan), clean);
        Plan::parse(&clean).unwrap();
        let gaps = schedule_gaps(&plan, &[]);
        assert_eq!(gaps.len(), 3, "{gaps:?}");
        assert!(gaps[1].contains("(start, ok, again)"), "{gaps:?}");
        assert_eq!(schedule_gaps(&clean, &[]), Vec::<String>::new());
    }

    /// Issue #4486: the owner's own sign-off that an `@workiq apply=` step needs stays, one of
    /// two, also in a plan with another error; so does a sign-off that is all a plan has.
    #[test]
    fn a_plan_for_a_schedule_keeps_the_signoff_its_microsoft_365_changes_need() {
        for note in [
            "note after send @alice:app Note it",
            "note after gone @alice:app Note it",
        ] {
            let plan = format!(
                "claim: C-1 They are sent\n\
                 draft @workiq Draft the replies\n\
                 first after draft approve @me Read them?\n\
                 ok after first approve @me claims=C-1 Send them?\n\
                 send after ok @workiq apply=draft\n\
                 {note}"
            );
            let clean = format!(
                "draft @workiq Draft the replies\n\
                 ok after draft approve @me Send them?\n\
                 send after ok @workiq apply=draft\n\
                 {note}"
            );
            assert_eq!(for_schedule(&plan), clean);
            assert_eq!(schedule_gaps(&clean, &[]), Vec::<String>::new());
        }
        let only = "ok approve @me Ship it?";
        assert_eq!(for_schedule(only), only);
    }

    /// Issue #4486: only words that say the plan check requires claims are read as saying so.
    #[test]
    fn a_note_says_claims_are_required_only_when_it_does() {
        for note in [
            "The plan check requires claims.",
            "The plan's checker needs at least one claim",
            "C-1 is here because the plan check refuses a plan without one",
            "The plan check doesn't pass without a claim",
            "Claims are required by the plan check",
            "One claim, to satisfy the plan check",
        ] {
            assert!(says_claims_required(note), "{note:?}");
        }
        for note in [
            "The plan check doesn't require claims",
            "The plan check needs no claims",
            "Claims are optional: the plan check passes a plan without them",
            "Each claim is proven by a check",
            "The plan check requires full access",
        ] {
            assert!(!says_claims_required(note), "{note:?}");
        }
    }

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
