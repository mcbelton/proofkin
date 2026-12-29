//! Plans drafted for a schedule (#4486): each run would wait for a person at a sign-off while
//! the schedule skips its slots, so such a plan gets no sign-off and no claims. A plan is for a
//! schedule when its request says so ([`super::Ask::for_schedule`]) or when the owner's words do
//! ([`said`]). The model is told ([`section`]), a draft that has them anyway goes back to it once
//! ([`super::tidy::schedule_gaps`]), and what is left then is taken out without it
//! ([`super::tidy::for_schedule`]).
//!
//! The owner's words are read narrowly, since a goal about Proofkin's schedule code, or about
//! code that runs every hour, keeps its claims and sign-offs. A goal this misses is still judged
//! by the model, from the same section of its prompt.

use std::sync::LazyLock;

use regex::Regex;

use super::{Request, subject_of, tidy};

/// What the prompt asks of every plan about its claims and sign-offs. It comes after the
/// examples, which have both.
const RULES: &str = "## Claims, and plans for a schedule\n\n\
    Claims are optional: the plan check passes a plan without them. Never say, in a comment, in \
    the plan's description or in a question, that the plan check requires them.\n\n\
    A plan for a schedule runs again and again with nobody there. It gets no `approve` step, no \
    `claim:` line and no `claims=`, whatever the format and the examples show: each run would \
    wait for a person, and the schedule skips its slots meanwhile. Its steps keep their \
    `verify=` checks. The one sign-off it keeps is the owner's own that an `@workiq apply=STEP` \
    step needs. A plan is for a schedule when what it should do says so, such as \"for a \
    schedule\" or \"runs every 30 minutes\". One that only changes Proofkin's schedule code \
    isn't: it keeps its claims and sign-offs.";

/// What the prompt adds when the plan is known to be for a schedule.
const THIS_ONE: &str = "\n\nThis plan is for a schedule: write it without claims and sign-offs.";

/// What a plan written again for a schedule is told besides the owner's note, since it is
/// otherwise to keep every step and claim.
pub(super) const REDRAFT: &str = "The plan is for a schedule: leave out its claims and \
    sign-offs, also those your last plan has.";

/// The prompt's section on claims, sign-offs and schedules.
pub(super) fn section(scheduled: bool) -> String {
    let this = if scheduled { THIS_ONE } else { "" };
    format!("{RULES}{this}\n\n")
}

/// Whether the plan `request` asks for is for a schedule: it says so, or its goal or note does,
/// or, for a plan written again without its goal, what its first line says it was for.
pub(super) fn is_for(request: &Request) -> bool {
    let earlier = request.change.as_ref().is_some_and(|change| {
        said(&change.note)
            || (request.goal.trim().is_empty()
                && subject_of(&change.plan).is_some_and(|subject| said(&subject)))
    });
    request.for_schedule || said(&request.goal) || earlier
}

/// How often something runs, after "every".
const OFTEN: &str = r"(?:every|each) (?:\d+ ?[mhd]\b|(?:(?:\d+|one|two|three|five|ten|fifteen|thirty|few|couple of|other|single|working|business) )?(?:minutes?|mins?|hours?|hrs?|days?|nights?|mornings?|afternoons?|evenings?|weeks?|weekdays?|weekends?|months?|(?:mon|tues|wednes|thurs|fri|satur|sun)days?)\b)";

/// A schedule, as a plan is for one. A quoted name is `""` here ([`tidy::unquoted`]).
const SCHEDULE: &str = r#"(?:for|on) (?:a|an|the|my|our|its) (?:(?:[\w-]+|"") ){0,2}?schedule\b"#;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a valid pattern")
}

/// A sentence that starts by asking for a plan for a schedule, or says that the plan is for one.
static ASKED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)^(?:please )?(?:(?:draft|write|make|create|prepare|give|(?:i|we) (?:want|need)) (?:me |us )?(?:a|the|this|my|our) (?:[\w-]+ ){{0,2}}?plan (?:(?:meant|that is|which is|that's) )?|(?:the|this|my|our) plan (?:is|will be|should be|must be) (?:meant )?){SCHEDULE}"
    ))
});

/// A plan for a schedule as a title, such as "Plan for a schedule".
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"(?i)^(?:(?:a|the|this|my|our) )?plan {SCHEDULE}")));

/// Words that can say that the plan runs again and again.
static RECURS: LazyLock<Regex> = LazyLock::new(|| {
    let plan = r"(?:(?:a|the|this|my|our) )?plan (?:(?:that|which) )?";
    let may = r"(?:(?:should|must|will|to) )?";
    pattern(&format!(
        r"(?i)\b(?:(?:(?:this|it) (?:is|will be|should be|must be) |{plan}{may}runs? )?{SCHEDULE}|(?:{plan})?{may}runs? (?:(?:[\w./'-]+ ){{0,6}}?{OFTEN}|(?:hourly|daily|nightly|weekly|monthly)\b)|{OFTEN})"
    ))
});

/// "Runs every 30 minutes", with nothing between.
static RUNS_EVERY: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\bruns? (?:every|each|hourly|daily|nightly|weekly|monthly)\b"));

/// Words of a goal about the schedule code itself.
static SCHEDULE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)schedul[\w-]*\.(?:rs|js|cjs|mjs|ts|py|md|css|html|json)\b|\bschedules\b|\bschedulers?\b|\bschedule(?:…|\.\.\.)|\bproofkin schedule\b|\bschedule(?:['’]s)? (?:code|page|dialog|form|list|module|feature|table|editor|view|tests?|docs|ui|card|button|menu|store|runner|engine|api|cli|command|logic|slots?)\b",
    )
});

/// How a sentence that asks for a change to code or docs starts.
const CHANGES: &[&str] = &[
    "add",
    "allow",
    "avoid",
    "build",
    "cache",
    "change",
    "correct",
    "create",
    "develop",
    "disable",
    "display",
    "document",
    "enable",
    "ensure",
    "extend",
    "fix",
    "handle",
    "have",
    "hide",
    "implement",
    "improve",
    "introduce",
    "keep",
    "let",
    "limit",
    "make",
    "migrate",
    "move",
    "persist",
    "poll",
    "prevent",
    "reduce",
    "refactor",
    "remove",
    "rename",
    "render",
    "replace",
    "retry",
    "reuse",
    "rewrite",
    "save",
    "show",
    "skip",
    "stop",
    "store",
    "support",
    "teach",
    "test",
    "update",
    "use",
    "validate",
    "warn",
];

/// Words that start a clause about something else than the plan.
const ABOUT_ANOTHER: &[&str] = &[
    "after", "because", "before", "how", "if", "that", "until", "when", "whenever", "where",
    "which", "while", "who", "whose", "why",
];

/// Words that start a statement, not something to do.
const SUBJECTS: &[&str] = &[
    "a", "an", "i", "it", "its", "my", "our", "proofkin", "some", "that", "the", "there", "these",
    "this", "those", "we",
];

/// What may follow "for a schedule" and leave it a schedule, not "the schedule page".
const GOES_ON: &[&str] = &[
    "and", "at", "every", "in", "of", "so", "that", "to", "which", "with", "without",
];

fn is_one_of(word: &str, list: &[&str]) -> bool {
    list.iter().any(|one| one.eq_ignore_ascii_case(word))
}

fn first_word(text: &str) -> &str {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .find(|word| !word.is_empty())
        .unwrap_or_default()
}

/// Whether the owner's words `text` say that the plan is for a schedule. What they quote says
/// nothing.
pub(super) fn said(text: &str) -> bool {
    let about_code = SCHEDULE_CODE.is_match(text);
    let plain: Vec<String> = text.lines().map(tidy::unquoted).collect();
    let sentences: Vec<&str> = plain
        .iter()
        .flat_map(|line| tidy::sentences(line, &['.', '!', '?', ';', ':']))
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || ".!?;:-*#".contains(c)))
        .collect();
    let changes = sentences
        .iter()
        .any(|sentence| is_one_of(first_word(sentence), CHANGES));
    sentences.iter().any(|sentence| {
        asked(sentence) || (!about_code && (titled(sentence) || recurs(sentence, changes)))
    })
}

/// Whether `sentence` asks for a plan for a schedule, or says that the plan is for one.
fn asked(sentence: &str) -> bool {
    ASKED
        .find(sentence)
        .is_some_and(|found| goes_on(&sentence[found.end()..]))
}

/// Whether `sentence` is a title that names a plan for a schedule.
fn titled(sentence: &str) -> bool {
    TITLE.find(sentence).is_some_and(|found| {
        let after = &sentence[found.end()..];
        after.is_empty() || after.starts_with(',')
    })
}

/// Whether `sentence` says that the plan runs again and again. On its own between commas ("…,
/// for a schedule", "runs every 30 minutes") it does; inside a sentence it may be about the
/// code, so not in a goal that asks for a change to some (`changes`), nor in a clause about
/// something else.
fn recurs(sentence: &str, changes: bool) -> bool {
    RECURS.find_iter(sentence).any(|found| {
        let (before, after) = (&sentence[..found.start()], &sentence[found.end()..]);
        let words = found.as_str().to_ascii_lowercase();
        let clause = before.rsplit([',', '(', '–', '—']).next();
        let clause: Vec<&str> = clause.unwrap_or_default().split_whitespace().collect();
        let schedule = words.ends_with("schedule");
        if (schedule && !goes_on(after)) || negated(&clause) {
            return false;
        }
        // "A plan for a schedule gets …" is about such plans.
        if schedule && clause.last().is_some_and(|w| is_one_of(w, &["plan"])) {
            return false;
        }
        let inside = !changes && !clause.iter().any(|word| is_one_of(word, ABOUT_ANOTHER));
        let first = before.trim().is_empty();
        if words.starts_with("every ") || words.starts_with("each ") {
            let subject = first_word(if first { after } else { sentence });
            return inside && !is_one_of(subject, SUBJECTS);
        }
        // "Make a plan that runs every hour" asks for the plan, not for a change.
        let asks = words.contains("plan ")
            && matches!(clause.as_slice(), [verb] if is_one_of(verb, &["create", "make"]));
        if !(clause.is_empty() || asks) || !(schedule || RUNS_EVERY.is_match(&words)) {
            return inside;
        }
        // "For a schedule, show its next run" changes what schedules show.
        !(schedule && first && is_one_of(first_word(after), CHANGES))
    })
}

/// Whether `after`, what follows "for a schedule", leaves it a schedule.
fn goes_on(after: &str) -> bool {
    after.is_empty()
        || after.starts_with([',', ')', '–', '—'])
        || (after.starts_with(' ')
            && (is_one_of(first_word(after), GOES_ON)
                || after.trim_start().starts_with(['(', '–', '—', '-'])))
}

/// Whether the last words of `clause` turn what follows them around ("not for a schedule").
fn negated(clause: &[&str]) -> bool {
    clause.iter().rev().take(4).any(|word| {
        is_one_of(word, &["not", "never", "no", "without"])
            || word.ends_with("n't")
            || word.ends_with("n’t")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #4486: a goal that says its plan is for a schedule is read as one; a goal about
    /// the schedule code, about such plans, or about code that runs again and again isn't.
    #[test]
    fn a_goal_is_for_a_schedule_only_when_it_says_so_of_its_own_plan() {
        for goal in [
            "For a schedule: check the open pull requests",
            "Check the open pull requests, for a schedule",
            "Write a plan for a schedule that reads src/schedule.rs for TODOs",
            "Triage new issues. This plan is for a schedule.",
            "Triage new issues\nIt is for a schedule",
            "Fix failing tests on main, runs every 30 minutes",
            "Fix failing tests on main. The plan runs every 30 minutes.",
            "Write a plan that runs every 30 minutes and triages new issues",
            "Make a plan that runs every 30 minutes and triages new issues",
            "Triage new issues; it runs every hour",
            "Run the link checker every night",
            "Check main's CI on a nightly schedule",
            "Check main's CI every 2h",
            "Every weekday, summarize the open pull requests",
            "Plan for a schedule",
            "Draft a one-step plan for the `devbox-wake` schedule",
        ] {
            assert!(said(goal), "{goal:?}");
        }
        for goal in [
            "",
            "Fix the parser",
            "Change src/schedule.rs so a schedule that runs every 30 minutes skips no slot",
            "Fix `src/schedule.rs`: a plan on a schedule, runs every 30 minutes, skips slots",
            "Show the next run on the schedule page",
            "For a schedule, show its next run in the plan's card",
            "Make the drafter add no claims to a plan for a schedule",
            "A plan for a schedule gets no sign-off: change src/plan_draft.rs",
            "When a plan is for a schedule, the drafter leaves out its claims",
            "Add a job that runs every 30 minutes",
            "Retry a scheduled plan every 2 minutes for an hour",
            "Fix the next-run time for the `nightly` schedule",
            "Fix the poller. It runs every 30 minutes and misses events",
            "Investigate why the poller that runs every 30 minutes misses events",
            "The agent loses its connection every night",
            "Triage new issues, not for a schedule",
            "Say what \"runs every 30 minutes\" means in the docs",
        ] {
            assert!(!said(goal), "{goal:?}");
        }
    }
}
