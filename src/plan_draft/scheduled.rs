//! Plans drafted for a schedule (#4486): each run would wait for a person at a sign-off while
//! the schedule skips its slots, so such a plan gets no sign-off and no claims. A plan is for a
//! schedule when its request says so ([`super::Ask::for_schedule`]) or when the owner's words do
//! ([`said`]). The model is told ([`section`]), a draft that has them anyway goes back to it once
//! ([`super::tidy::schedule_gaps`]), and what is left then is taken out without it
//! ([`super::tidy::for_schedule`]).
//!
//! Without claims, only a step's `expect=` can tell a run that did its work from one whose model
//! merely answered (#4569). The model is asked for one, and a draft without it goes back once for
//! it ([`expect_gap`]). A draft that still has none is warned, as its schedule would be: only the
//! model can tell its step which words to answer with.
//!
//! The owner's words count only when they say it of the plan itself, since a sign-off lost by
//! mistake is worse than one too many: "the importer runs every night" and "the release
//! schedule" say nothing of the plan. A draft that only the words made one for a schedule says so
//! ([`notice`]), and its redraft still warns of each claim and sign-off it left out. A goal this
//! misses is still judged by the model, from the same section of its prompt.

use std::sync::LazyLock;

use regex::Regex;

use super::{Request, subject_of, tidy};
use crate::plan::{Plan, Problem, unjudged_schedule};

/// What the prompt asks of every plan about its claims and sign-offs. It comes after the
/// examples, which have both.
const RULES: &str = "## Claims, and plans for a schedule\n\n\
    Claims are optional: the plan check passes a plan without them. Never say, in a comment, in \
    the plan's description or in a question, that the plan check requires them.\n\n\
    A plan for a schedule runs again and again with nobody there. It gets no `approve` step, no \
    `claim:` line and no `claims=`, whatever the format and the examples show: each run would \
    wait for a person, and the schedule skips its slots meanwhile. Its steps keep their \
    `verify=` checks. Without claims, only `expect=` tells a run that did its work from one that \
    didn't: give one to the step that does the plan's work, such as `expect=*word*`, and end \
    what to do with the word to answer with once the work is done, also when there was nothing \
    to do. Take a word that an answer about work that failed wouldn't have: `expect=*synced*` \
    also matches \"not synced\", which `expect=*sync-complete*` doesn't. The one sign-off it \
    keeps is the owner's own that an `@workiq apply=STEP` step needs. A plan is for a schedule only when the owner says so of the plan itself, such as \
    \"a plan for a schedule\". One about code or a job that runs again and again, about a \
    release schedule or about Proofkin's schedule code isn't: it keeps its claims and sign-offs.";

/// What the prompt adds when the plan is known to be for a schedule.
const THIS_ONE: &str = "\n\nThis plan is for a schedule: write it without claims and sign-offs, \
    and with an `expect=` on the step that does its work.";

/// What a plan written again for a schedule is told besides the owner's note, since it is
/// otherwise to keep every step and claim.
pub(super) const REDRAFT: &str = "The plan is for a schedule: leave out its claims and \
    sign-offs, also those your last plan has, and if no step has an `expect=`, give one to the \
    step that does its work.";

/// What [`Problem::code`] says of a draft that only the owner's words made one for a schedule.
pub(super) const READ_AS: &str = "read_as_for_schedule";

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

/// What a draft says when only the owner's words made it one for a schedule: they may have been
/// read wrong, and it lost its sign-offs and claims to that.
pub(super) fn notice() -> Problem {
    Problem {
        step: None,
        claim: None,
        code: Some(READ_AS),
        error: false,
        info: false,
        message: "Drafted as a plan for a schedule, as your words say: its sign-offs and claims \
            were left out. If it isn't for one, reword that and draft it again"
            .to_owned(),
        details: Vec::new(),
        fixes: Vec::new(),
    }
}

/// What sends plan `text`, for a schedule, back to the model once when no step of it has an
/// `expect=` (#4569). Claims it still has don't count: they are taken out.
pub(super) fn expect_gap(text: &str) -> Option<String> {
    unjudged_schedule(&Plan::parse_lines(&tidy::for_schedule(text)).0)?;
    Some(
        "it is for a schedule and no step has an `expect=`: nothing tells a run that did its work \
         from one that didn't. Give the step that does the work one, such as `expect=*word*`, \
         and end what it does with the word to answer with once the work is done, also when \
         there was nothing to do"
            .to_owned(),
    )
}

/// How often a plan runs, after "runs".
const OFTEN: &str = r"(?:(?:every|each) (?:\d+ ?[mhd]\b|(?:(?:\d+|one|two|three|five|ten|fifteen|thirty|few|couple of|other|single|working|business) )?(?:minutes?|mins?|hours?|hrs?|days?|nights?|mornings?|afternoons?|evenings?|weeks?|weekdays?|weekends?|months?|(?:mon|tues|wednes|thurs|fri|satur|sun)days?)\b)|(?:hourly|daily|nightly|weekly|monthly)\b)";

/// A schedule that plans run on, not a timeline such as "the release schedule". One named in
/// backticks is "named" here ([`NAMED`]).
const SCHEDULE: &str = r"for (?:a (?:(?:recurring|hourly|daily|nightly|weekly|monthly) )?|(?:a|the|my|our) named )schedule\b";

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a valid pattern")
}

/// A schedule by its name, such as "`devbox-wake` schedule".
static NAMED: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)`[\w.-]+` schedule\b"));

/// A sentence that starts by asking for a plan for a schedule, or for one that runs every hour.
static ASKED: LazyLock<Regex> = LazyLock::new(|| {
    let ask = "(?:draft|write|make|create|prepare|give|(?:i|we) (?:want|need)) (?:me |us )?";
    let plan = r"(?:[\w-]+ ){0,2}?plan";
    pattern(&format!(
        r"(?i)^(?:please )?(?:{ask}(?:a|the|this|my|our) {plan} (?:(?:meant|that is|which is|that's) )?{SCHEDULE}|(?:draft|write|make|redraft|rewrite) (?:it|this) (?:again )?{SCHEDULE}|{ask}a {plan} (?:that|which) (?:(?:should|must|will) )?runs? {OFTEN})"
    ))
});

/// A sentence that starts by saying that the plan is for a schedule, or that it runs every hour.
static STATED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)^(?:(?:the|this) plan (?:is|will be|should be|must be) (?:meant )?{SCHEDULE}|this plan (?:(?:should|must|will) )?(?:be )?runs? {OFTEN})"
    ))
});

/// "For a schedule" on its own: as a sentence, as a title ("Plan for a schedule") or after what
/// the plan does ("…, for a schedule that runs every hour").
static ALONE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)(?:^(?:(?:(?:a|this|my|our) )?plan )?|(?:[,(–—]| -) ?){SCHEDULE}(?:,? (?:(?:that|which) runs? )?{OFTEN})?\)?$"
    ))
});

/// Words of a goal about the schedule code itself.
static SCHEDULE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)schedul[\w-]*\.(?:rs|js|cjs|mjs|ts|py|md|css|html|json)\b|\bschedules\b|\bschedulers?\b|\bschedule(?:…|\.\.\.)|\bproofkin schedule\b|\bschedule(?:['’]s)? (?:code|page|dialog|form|list|module|feature|table|editor|view|tests?|docs|ui|card|button|menu|store|runner|engine|api|cli|command|logic|slots?)\b",
    )
});

/// What may follow "for a schedule" and leave it a schedule, not "the schedule page".
const GOES_ON: &[&str] = &[
    "and", "at", "every", "in", "of", "so", "that", "to", "which", "with", "without",
];

/// Whether the owner's words `text` say that the plan is for a schedule. What they quote says
/// nothing.
pub(super) fn said(text: &str) -> bool {
    let about_code = SCHEDULE_CODE.is_match(text);
    text.lines().any(|line| {
        let line = tidy::unquoted(&NAMED.replace_all(line, "named schedule"));
        tidy::sentences(&line, &['.', '!', '?', ';', ':'])
            .into_iter()
            .map(|s| s.trim_matches(|c: char| c.is_whitespace() || ".!?;:-*#".contains(c)))
            .any(|sentence| {
                starts(sentence, &ASKED)
                    || (!about_code && (starts(sentence, &STATED) || ALONE.is_match(sentence)))
            })
    })
}

/// Whether `sentence` starts with `words`, and a schedule they end in stays one.
fn starts(sentence: &str, words: &Regex) -> bool {
    words.find(sentence).is_some_and(|found| {
        !found.as_str().to_ascii_lowercase().ends_with("schedule")
            || goes_on(&sentence[found.end()..])
    })
}

/// Whether `after`, what follows "for a schedule", leaves it a schedule.
fn goes_on(after: &str) -> bool {
    if after.is_empty() || after.starts_with([',', ')', '–', '—']) {
        return true;
    }
    after.strip_prefix(' ').is_some_and(|next| {
        let word = next
            .split(|c: char| !c.is_alphanumeric())
            .next()
            .unwrap_or_default();
        next.starts_with(['(', '–', '—', '-'])
            || GOES_ON.iter().any(|one| one.eq_ignore_ascii_case(word))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #4486: a goal that says its plan is for a schedule is read as one; a goal about
    /// the schedule code, about such plans, about a release schedule, or about something that
    /// runs again and again isn't.
    #[test]
    fn a_goal_is_for_a_schedule_only_when_it_says_so_of_its_own_plan() {
        for goal in [
            "For a schedule: check the open pull requests",
            "Check the open pull requests, for a schedule",
            "Check the open pull requests (for a nightly schedule)",
            "Triage the new issues, for a schedule that runs every 30 minutes",
            "Write a plan for a schedule that reads src/schedule.rs for TODOs",
            "Triage new issues. This plan is for a schedule.",
            "Fix failing tests on main. This plan runs every 30 minutes.",
            "Check the open issues. This plan must be run every hour.",
            "Write a plan that runs every 30 minutes and triages new issues",
            "Please make a plan that runs nightly and triages new issues",
            "Write it for a schedule: leave the parser's tests out",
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
            "Make a plan for a schedule page",
            "For a schedule, show its next run in the plan's card",
            "Make the drafter add no claims to a plan for a schedule",
            "A plan for a schedule gets no sign-off: change src/plan_draft.rs",
            "When a plan is for a schedule, the drafter leaves out its claims",
            "Retry a scheduled plan every 2 minutes for an hour",
            "Fix the next-run time for the `nightly` schedule",
            "Fix the poller. It runs every 30 minutes and misses events",
            "Optimize schedule computation. It runs every 30 minutes.",
            "Debug the poller. It runs every 30 minutes and misses events.",
            "Please fix the importer crash. The importer runs every night.",
            "The backup runs every night but sometimes skips. Find out why.",
            "Investigate the importer, it crashes every night",
            "Investigate why the poller that runs every 30 minutes misses events",
            "The importer runs every night, so give the fix step a 30m timeout.",
            "Debug the timeout in nightly.plan. The plan runs every night.",
            "Triage new issues; it runs every hour",
            "Check main's CI on a nightly schedule",
            "Draft a plan for the Q3 release schedule",
            "Draft a plan for the \"Q3 release\" schedule",
            "Write a plan for our release schedule",
            "Triage new issues, not for a schedule",
            "Say what \"this plan runs every 30 minutes\" means in the docs",
        ] {
            assert!(!said(goal), "{goal:?}");
        }
    }
}
