//! Steps that ask for runs on an operating system no peer they may run on runs (#1781): "200-run
//! loops on Linux and Windows" for a squad of Windows machines. The plan check warns of them,
//! naming the system and the squad, by the system each member last reported (see
//! [`crate::trust::TrustStore::os`]). A member whose system isn't known might run it, so it
//! warns only when every member's is known.
//!
//! A step asks for runs on a system with `os=` ([`Step::os`]), or with a clear request in what
//! it says to do ([`requested_systems`]); a system its words only mention asks for none (#2332).

use std::collections::BTreeSet;

use super::checking::Problem;
use super::parsing::without_code_spans;
use super::waits::{CHANGE_WORDS, bare_word, ends_sentence, item_mark, list_item, negative};
use super::{Plan, Recipients, SquadStore, Step, Target};
use crate::agent::PeerInfo;

/// The systems a step's `os=` names, as peers report theirs (Rust's names for them).
pub(super) const SYSTEMS: &[&str] = &["linux", "windows", "macos"];

/// Verbs that ask for runs there when given as an instruction: "Run the tests on macOS", "Check
/// it with 200-run loops on Linux".
const RUN_VERBS: &[&str] = &[
    "build",
    "check",
    "confirm",
    "execute",
    "loop",
    "re-run",
    "rebuild",
    "repeat",
    "reproduce",
    "rerun",
    "retest",
    "run",
    "test",
    "verify",
];

/// Words that may come between the start of an instruction's clause and its verb: "Please also
/// run …", "Then just rerun …". So may a longer word ending in "ly" ("Finally run …").
const FILLER_WORDS: &[&str] = &[
    "again", "also", "always", "first", "just", "next", "now", "only", "please", "still",
];

/// Words a clause may start with before the instruction it goes on with: "Then fix the parser
/// and run …".
const JOINING_WORDS: &[&str] = &["and", "or", "so", "then"];

/// Words after which "to" starts an instruction: "Make sure to run …", "You need to run …".
const TO_WORDS: &[&str] = &["have", "has", "need", "needs", "remember", "sure", "want"];

/// Words that start another clause than the request before them: a system named after one isn't
/// where it asks to run ("Run the tests that fail on Windows", "Run it on Linux rather than on
/// Windows").
const CLAUSE_WORDS: &[&str] = &[
    "although", "because", "but", "except", "how", "if", "instead", "rather", "since", "than",
    "that", "though", "unless", "what", "when", "whenever", "where", "whereas", "whether", "which",
    "while", "who", "whom", "whose", "why",
];

/// Verbs that say a run passes there: "once the loops pass on Linux".
const PASS_VERBS: &[&str] = &["pass", "passes", "succeed", "succeeds", "work", "works"];

/// Words after which a run passing there is what the step waits for or must make true: "Approve
/// once the loops pass on Linux", "Make sure the tests pass on Windows", "Fix it so it works on
/// macOS", "The new test must pass on Linux".
const GOAL_WORDS: &[&str] = &[
    "after", "ensure", "if", "must", "once", "should", "so", "sure", "until", "when",
];

/// Words after which "that" says what must be true: "Check that the tests pass on Windows".
const CHECK_WORDS: &[&str] = &["check", "confirm", "ensure", "sure", "verify"];

/// Words a list of systems may have besides their names: "both Linux and macOS", "a Windows
/// machine", "the Linux devbox".
const LIST_WORDS: &[&str] = &[
    "a", "all", "an", "and", "both", "each", "either", "every", "or", "the", "your",
];

/// Words that may follow where a request runs: "on Linux first", "on a Windows machine", "on
/// Linux with the debug build" (see [`place_ends`] for the others). After any other word, a
/// system names what that word is about ("the docs on Windows support", "Test coverage on Linux
/// is low"), not where it runs.
const AFTER_PLACE: &[&str] = &[
    "across", "after", "again", "against", "agent", "agents", "also", "and", "as", "at", "before",
    "box", "boxes", "by", "computer", "devbox", "devboxes", "during", "first", "for", "from",
    "host", "hosts", "in", "inside", "into", "laptop", "laptops", "like", "machine", "machines",
    "member", "members", "next", "now", "only", "or", "over", "pc", "pcs", "peer", "peers", "per",
    "runner", "runners", "server", "servers", "so", "then", "through", "to", "too", "twice",
    "under", "using", "via", "vm", "vms", "with", "within", "without", "worker", "workers",
];

/// The system a word names, as peers report it (`linux`, `windows`, `macos`). "windows" in
/// lower case is the common noun.
fn system_named(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "linux" | "ubuntu" | "debian" | "fedora" => Some("linux"),
        "windows" if word != "windows" => Some("windows"),
        "macos" | "osx" | "mac" => Some("macos"),
        _ => None,
    }
}

/// A system's name in words: "Linux", "Windows", "macOS", or as a peer reported it.
fn system_text(os: &str) -> &str {
    match os {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    }
}

/// Whether `word` (bare) says not to: "not", "never", "no", "don't"; not "without", which says
/// what a run goes without.
fn says_not(word: &str) -> bool {
    word != "without" && negative(word)
}

/// How many parentheses `word` opens.
fn opens(word: &str) -> usize {
    word.trim_start_matches(['"', '\'', '*', '\u{201c}'])
        .chars()
        .take_while(|&c| c == '(')
        .count()
}

/// How many parentheses `word` closes.
fn closes(word: &str) -> usize {
    word.trim_end_matches(['.', ',', ';', ':', '!', '?', '"', '\'', '*', '\u{201d}'])
        .chars()
        .rev()
        .take_while(|&c| c == ')')
        .count()
}

/// Whether `word` ends a clause: a comma, colon or semicolon after it, or it is a dash.
fn ends_clause(word: &str) -> bool {
    let word = word.trim_end_matches(['"', '\'', '*', '\u{201d}']);
    word.ends_with([',', ';', ':']) || matches!(word, "-" | "--" | "\u{2013}" | "\u{2014}")
}

/// Where the clause of word `words[at]` of a sentence starts, and its words before it without
/// the asides in parentheses between: from the sentence's start, a comma, colon, semicolon or
/// dash, or the parenthesis it is in.
fn clause_before<'a>(words: &[&'a str], at: usize) -> (usize, Vec<&'a str>) {
    let mut before = Vec::new();
    if opens(words[at]) > 0 {
        return (at, before);
    }
    let (mut start, mut aside) = (0, 0);
    for (i, &word) in words[..at].iter().enumerate().rev() {
        let (open, close) = (opens(word), closes(word));
        if aside > 0 {
            aside = (aside + close).saturating_sub(open);
            continue;
        }
        if ends_clause(word) {
            start = i + 1;
            break;
        }
        if close > open {
            aside = close - open;
            continue;
        }
        before.push(word);
        if open > close {
            start = i;
            break;
        }
    }
    before.reverse();
    (start, before)
}

/// The systems a list at the start of `words` names, as after "on" or "under", and how many
/// words it has: "both Linux and macOS", "Linux, Windows or macOS", "a Windows machine" (its "a
/// Windows"). It ends before a word that is neither a system nor one such as "and", and after
/// one that ends a clause or a parenthesis, unless another system follows its comma.
fn systems_listed(words: &[&str]) -> (Vec<&'static str>, usize) {
    let named = |at: usize| {
        let word = words.get(at)?;
        system_named(word.trim_matches(|c: char| !c.is_alphanumeric()))
    };
    let mut systems = Vec::new();
    let mut used = 0;
    while let Some(&word) = words.get(used) {
        let bare = bare_word(word);
        match named(used) {
            Some(os) if !systems.contains(&os) => systems.push(os),
            Some(_) => {}
            None if bare.is_empty() || LIST_WORDS.contains(&bare.as_str()) => {}
            None => break,
        }
        used += 1;
        if ends_clause(word) || closes(word) > 0 {
            let joined = words
                .get(used)
                .is_some_and(|next| matches!(bare_word(next).as_str(), "and" | "or"));
            let more = named(used).is_some() || (joined && named(used + 1).is_some());
            if !word.ends_with(',') || !more {
                break;
            }
        }
    }
    (systems, used)
}

/// The systems `words` name when they say only where something runs: "on Linux", "On Windows
/// and macOS,".
fn where_named(words: &[&str]) -> Option<Vec<&'static str>> {
    let (first, rest) = words.split_first()?;
    if !matches!(bare_word(first).as_str(), "on" | "under") {
        return None;
    }
    let (systems, used) = systems_listed(rest);
    (used == rest.len() && !systems.is_empty()).then_some(systems)
}

/// Whether `next`, the word after the systems a request names, leaves them where it runs: a word
/// of [`AFTER_PLACE`], one that starts another clause or a goal, a number ("on Windows 11"), a
/// word ending in "ly" ("on Linux natively") or an aside.
fn place_ends(next: &str) -> bool {
    let bare = bare_word(next);
    let word = bare.as_str();
    word.is_empty()
        || word.starts_with(|c: char| c.is_ascii_digit())
        || (word.len() > 5 && word.ends_with("ly"))
        || opens(next) > 0
        || [AFTER_PLACE, CLAUSE_WORDS, GOAL_WORDS]
            .iter()
            .any(|words| words.contains(&word))
}

/// Whether a verb with `before` before it in its clause is given as an instruction, and the
/// systems its clause names before it ("On Linux run …"). It is when it starts its clause, or
/// comes after "then", "so", "must" or "should", after "to" after a word such as "sure" or
/// "need", after "and" or "or" in a clause an instruction starts ("Fix the parser and run …"),
/// or after where it runs ("On Linux run …"), maybe with words such as "also" or "just" between.
/// Not after a subject ("the tests also run …"), nor in a clause that says not to.
fn instruction(before: &[&str]) -> Option<Vec<&'static str>> {
    let words: Vec<String> = before
        .iter()
        .map(|w| bare_word(w))
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| says_not(w)) {
        return None;
    }
    let filler = |w: &str| FILLER_WORDS.contains(&w) || (w.len() > 5 && w.ends_with("ly"));
    let Some(last) = words.iter().rposition(|w| !filler(w)) else {
        return Some(Vec::new());
    };
    let first = words
        .iter()
        .map(String::as_str)
        .find(|w| !filler(w) && !JOINING_WORDS.contains(w))
        .unwrap_or_default();
    let instructs = match words[last].as_str() {
        "then" | "so" | "must" | "should" => true,
        "to" => last > 0 && TO_WORDS.contains(&words[last - 1].as_str()),
        "and" | "or" => RUN_VERBS.contains(&first) || CHANGE_WORDS.contains(&first),
        _ => false,
    };
    if instructs {
        return Some(Vec::new());
    }
    where_named(before)
}

/// Whether a verb that says a run passes, with `before` before it in its clause, says what the
/// step waits for or must make true: after a word such as "once", "until" or "so", or "that"
/// after one that checks, with no word between that says not to or starts another clause.
fn goal(before: &[&str]) -> bool {
    let words: Vec<String> = before
        .iter()
        .map(|w| bare_word(w))
        .filter(|w| !w.is_empty())
        .collect();
    let opens_goal = |at: usize| {
        let word = words[at].as_str();
        GOAL_WORDS.contains(&word)
            || (word == "that" && at > 0 && CHECK_WORDS.contains(&words[at - 1].as_str()))
    };
    let Some(at) = (0..words.len()).rev().find(|&at| opens_goal(at)) else {
        return false;
    };
    words[at + 1..].iter().enumerate().all(|(n, w)| {
        !says_not(w) && (!CLAUSE_WORDS.contains(&w.as_str()) || (n == 0 && w == "that"))
    })
}

/// The systems named after "on" or "under" in the rest of a request's clause, from
/// `words[from]`: to the end of its clause or of the parenthesis it is in, or to a word that
/// starts another clause ("that", "because", "but", …) or says not to. An aside in parentheses
/// counts only when it says where ("(on Linux and Windows)"). Systems followed by a word that
/// isn't where it runs end it, not counted (see [`place_ends`]).
fn systems_after(words: &[&str], from: usize) -> Vec<&'static str> {
    let mut systems = Vec::new();
    let mut at = from;
    while let Some(&word) = words.get(at) {
        let bare = bare_word(word);
        let place = matches!(bare.as_str(), "on" | "under");
        let (open, close) = (opens(word), closes(word));
        if open > close && !place {
            let mut depth = open - close;
            while depth > 0 && at + 1 < words.len() {
                at += 1;
                depth = (depth + opens(words[at])).saturating_sub(closes(words[at]));
            }
            if ends_clause(words[at]) {
                break;
            }
            at += 1;
            continue;
        }
        if says_not(&bare) || CLAUSE_WORDS.contains(&bare.as_str()) {
            break;
        }
        if place {
            let (named, used) = systems_listed(&words[at + 1..]);
            at += used;
            let ended = ends_clause(words[at]) || closes(words[at]) > 0;
            if !named.is_empty() && !ended && words.get(at + 1).is_some_and(|w| !place_ends(w)) {
                break;
            }
            for os in named {
                if !systems.contains(&os) {
                    systems.push(os);
                }
            }
            if ended {
                break;
            }
            at += 1;
            continue;
        }
        if close > open || ends_clause(word) {
            break;
        }
        at += 1;
    }
    systems
}

/// The systems word `words[at]` of a sentence asks for runs on: when it is a run verb given as an
/// instruction, those named in its clause after it and where its clause says it runs ("On
/// Windows, run …"); when it says a run passes there as a goal, those named after it.
fn asked_at(words: &[&str], at: usize) -> Vec<&'static str> {
    let word = bare_word(words[at]);
    if RUN_VERBS.contains(&word.as_str()) {
        let (start, before) = clause_before(words, at);
        let Some(mut systems) = instruction(&before) else {
            return Vec::new();
        };
        if start > 0 && words[start - 1].ends_with([',', ':']) {
            let (_, mut lead) = clause_before(words, start - 1);
            lead.push(words[start - 1]);
            systems.extend(where_named(&lead).unwrap_or_default());
        }
        systems.extend(systems_after(words, at + 1));
        systems
    } else if PASS_VERBS.contains(&word.as_str()) && goal(&clause_before(words, at).1) {
        systems_after(words, at + 1)
    } else {
        Vec::new()
    }
}

/// The systems `text` asks for runs on, as peers report them, in the order it names them: those
/// a clear request names, each after "on" or "under" (#2332):
/// - in an instruction to run, test, build, check or reproduce, in its clause: "Run the tests on
///   macOS", "then run 200-run loops on Linux and Windows", "Check it with 200-run loops on
///   Linux", "Fix the parser and rerun it on Windows", "The new test must run on Windows too",
///   and before it: "On Linux, run the e2e tests";
/// - in a run passing there that the step waits for or must make true: "Approve once the loops
///   pass on Linux", "Make sure the tests pass on Windows".
///
/// A system only mentioned asks for nothing: in a statement ("CI runs on Linux", "the e2e tests
/// also run on Windows", "the build breaks on macOS"), as what something is about ("Verify the
/// notes on Windows support", "Test coverage on Linux is low"), in a clause of its own after a
/// request ("Run the tests that fail on Windows"), in a clause that says not to ("Don't run the
/// tests on Linux"), not after "on" or "under" ("Fix the Linux build"), or in an example in
/// backticks. A sentence ends at the end of its line.
pub(super) fn requested_systems(text: &str) -> Vec<&'static str> {
    let prose = without_code_spans(text);
    let mut found: Vec<&'static str> = Vec::new();
    for line in prose.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let words = match words.split_first() {
            Some((mark, rest)) if list_item(line) && item_mark(mark) => rest,
            _ => &words[..],
        };
        for sentence in words.split_inclusive(|word| ends_sentence(word)) {
            for at in 0..sentence.len() {
                for os in asked_at(sentence, at) {
                    if !found.contains(&os) {
                        found.push(os);
                    }
                }
            }
        }
    }
    found
}

/// The peers a step goes to, by name, and how the warning names them ("#devboxes", "alice"):
/// the members of its squad (every peer on the allowlist for `#any`), or the peer it names.
fn members_of(
    target: &Target,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Option<(String, Vec<String>)> {
    match target {
        Target::Squad(name) if squads.is_any(name) => {
            let mut all: BTreeSet<String> = peers.iter().map(|p| p.name.clone()).collect();
            all.extend(recipients.trust.peers.iter().map(|p| p.name.clone()));
            Some((format!("#{name}"), all.into_iter().collect()))
        }
        Target::Squad(name) => Some((format!("#{name}"), squads.get(name)?.members.clone())),
        Target::Peer(name) if name != "me" => Some((name.clone(), vec![name.clone()])),
        _ => None,
    }
}

/// The steps a sign-off checks the work of: those it runs after, and those a sign-off it runs
/// after checks.
fn checked_steps<'a>(plan: &'a Plan, signoff: &Step) -> Vec<&'a Step> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut todo: Vec<&str> = signoff.after.iter().map(String::as_str).collect();
    let mut found = Vec::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(step) = plan.steps.iter().find(|s| s.id == id) else {
            continue;
        };
        if step.approve {
            todo.extend(step.after.iter().map(String::as_str));
        } else {
            found.push(step);
        }
    }
    found
}

/// "alice and bob run Windows; carol runs macOS", for `systems` of members by name.
fn systems_text(systems: &[(String, String)]) -> String {
    let mut by_os: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, os) in systems {
        match by_os.iter_mut().find(|(o, _)| o == os) {
            Some((_, names)) => names.push(name),
            None => by_os.push((os, vec![name])),
        }
    }
    by_os
        .iter()
        .map(|(os, names)| {
            let verb = if names.len() == 1 { "runs" } else { "run" };
            let names = match names.split_last() {
                Some((last, [])) => (*last).to_owned(),
                Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
                None => String::new(),
            };
            format!("{names} {verb} {}", system_text(os))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Warnings for the steps of `plan` that ask for runs on a system no peer they may run on runs,
/// by `os=` or a clear request in their text, by the system each peer last reported, naming the
/// system and the squad: a sign-off's, by the peers of the steps it checks. None when a member's
/// system isn't known.
pub(super) fn warnings(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<Problem> {
    let mut problems = Vec::new();
    for step in plan.steps.iter().filter(|s| s.availability.is_none()) {
        let mut asked: Vec<&str> = step.os.iter().map(String::as_str).collect();
        for os in requested_systems(&step.prompt) {
            if !asked.contains(&os) {
                asked.push(os);
            }
        }
        if asked.is_empty() {
            continue;
        }
        let runs_on = if step.approve {
            checked_steps(plan, step)
        } else {
            vec![step]
        };
        let mut targets: Vec<Target> = Vec::new();
        for step in runs_on {
            targets.push(step.target.clone());
            if let Some(fallback) = &step.fallback {
                targets.push(Target::Squad(fallback.squad.clone()));
            }
        }
        let squads_only = targets.iter().all(|t| matches!(t, Target::Squad(_)));
        let mut groups: Vec<String> = Vec::new();
        let mut members: Vec<String> = Vec::new();
        let mut known = !targets.is_empty();
        for target in &targets {
            let Some((group, names)) = members_of(target, peers, squads, recipients) else {
                known = false;
                break;
            };
            if !groups.contains(&group) {
                groups.push(group);
            }
            for name in names {
                if !members.contains(&name) {
                    members.push(name);
                }
            }
        }
        if !known || members.is_empty() {
            continue;
        }
        let Some(systems) = members
            .iter()
            .map(|name| Some((name.clone(), recipients.trust.os_of(name)?.to_owned())))
            .collect::<Option<Vec<(String, String)>>>()
        else {
            continue;
        };
        let missing: Vec<&str> = asked
            .into_iter()
            .filter(|os| !systems.iter().any(|(_, has)| has == os))
            .map(system_text)
            .collect();
        if missing.is_empty() {
            continue;
        }
        let groups = groups.join(" or ");
        let who = match (squads_only, step.approve) {
            (true, false) => format!("no member of {groups}"),
            (true, true) => format!("no member of {groups}, where the steps it checks run,"),
            (false, false) => format!("no peer it may run on ({groups})"),
            (false, true) => format!("no peer the steps it checks may run on ({groups})"),
        };
        problems.push(Problem {
            step: Some(step.id.clone()),
            claim: None,
            code: None,
            error: false,
            info: false,
            details: Vec::new(),
            message: format!(
                "it asks for runs on {}, and {who} runs {}: {}",
                missing.join(" and "),
                missing.join(" or "),
                systems_text(&systems)
            ),
            fixes: Vec::new(),
        });
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::KnowledgeBase;
    use crate::llm::Provider;
    use crate::plan::preflight;
    use crate::plan::testing::any_peer;
    use crate::skills::Skills;
    use crate::trust::{TrustStore, TrustedPeer};

    /// The plan check's warnings about systems for `text`, for squad #devboxes of alpha and
    /// beta, connected, with the systems in `systems` as they last reported them (none: an
    /// older peer that reports none).
    fn os_warnings(text: &str, systems: [Option<&str>; 2]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peers: Vec<PeerInfo> = ["alpha", "beta"]
            .into_iter()
            .map(|name| any_peer(name, vec![Provider::Copilot], &["app"]))
            .collect();
        let mut trust = TrustStore::default();
        for (peer, os) in peers.iter().zip(systems) {
            trust.peers.push(
                serde_json::from_value::<TrustedPeer>(
                    serde_json::json!({ "name": peer.name, "id": peer.id }),
                )
                .unwrap(),
            );
            if let Some(os) = os {
                assert!(trust.remember_os(&peer.id, os));
            }
        }
        let recipients = Recipients::new(trust, Vec::new());
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["alpha".into(), "beta".into()])
            .unwrap();
        let plan = Plan::parse(text).unwrap();
        preflight(&plan, &peers, &squads, &kb, &skills, &recipients)
            .into_iter()
            .filter(|p| p.message.starts_with("it asks for runs on"))
            .inspect(|p| assert!(!p.error, "{p:?}"))
            .map(|p| format!("{}: {}", p.step.unwrap_or_default(), p.message))
            .collect()
    }

    /// As in plan 1049: a step and a sign-off asking for Linux runs, the sign-off of the
    /// step's work.
    const PLAN_1049: &str = "fix #devboxes:app Fix the flaky test, then run 200-run loops on \
        Linux and Windows\naccept after fix approve @me Approve once the 200-run loops pass on \
        Linux";

    /// On a squad whose members all run Windows, a step and a sign-off asking for Linux runs
    /// get a plan-check warning naming Linux and the squad; the sign-off by the squad of the
    /// steps it checks.
    #[test]
    fn a_plan_asking_for_linux_runs_on_an_all_windows_squad_gets_a_warning_naming_linux_and_the_squad()
     {
        assert_eq!(
            os_warnings(PLAN_1049, [Some("windows"), Some("Windows")]),
            [
                "fix: it asks for runs on Linux, and no member of #devboxes runs Linux: alpha \
                 and beta run Windows",
                "accept: it asks for runs on Linux, and no member of #devboxes, where the steps \
                 it checks run, runs Linux: alpha and beta run Windows",
            ]
        );
    }

    /// The same plan gets no such warning when a member of the squad runs Linux, nor when a
    /// member's system isn't known (an older peer reports none): it might run Linux.
    #[test]
    fn a_plan_asking_for_linux_runs_gets_no_warning_when_a_member_of_its_squad_runs_linux_or_may() {
        assert!(os_warnings(PLAN_1049, [Some("windows"), Some("linux")]).is_empty());
        assert!(os_warnings(PLAN_1049, [Some("windows"), None]).is_empty());
    }

    /// A request to run on a system counts, not any mention of its name: not one outside a
    /// sentence asking for runs, one not after "on", one a sentence says not to make, nor
    /// one in an example in backticks.
    #[test]
    fn only_a_request_to_run_on_a_system_counts_not_a_mention_of_its_name() {
        assert_eq!(
            requested_systems("Check it with 200-run loops on Linux and Windows."),
            ["linux", "windows"]
        );
        assert_eq!(requested_systems("Run the tests on macOS"), ["macos"]);
        assert_eq!(
            requested_systems("Fix the build. Then build it on both Linux and macOS"),
            ["linux", "macos"]
        );
        for text in [
            "Fix the Linux build",
            "Windows paths break the tests",
            "The bug shows on Linux only",
            "Don't run the tests on Linux",
            "Run the tests on windows that open",
            "Run it as in `run the tests on Linux`",
        ] {
            assert!(requested_systems(text).is_empty(), "{text}");
        }
    }

    /// The warning all three tests below look for, for a squad whose members all run Windows.
    const NO_LINUX: &str = "fix: it asks for runs on Linux, and no member of #devboxes runs \
        Linux: alpha and beta run Windows";

    /// A step's `os=` asks for runs on its systems, whatever its words say (#2332): on a squad
    /// whose members all run Windows, `os=linux` on a step whose words name no system warns as
    /// a request in them would, and with the systems its words ask for after its own. It warns
    /// of none a member runs, nor when a member's system isn't known; on a step pinned to a peer,
    /// by that peer's system.
    #[test]
    fn an_os_option_warns_when_no_member_it_may_run_on_runs_its_system() {
        let windows = [Some("windows"), Some("windows")];
        assert_eq!(
            os_warnings("fix #devboxes:app os=linux Fix the flaky test", windows),
            [NO_LINUX]
        );
        assert_eq!(
            os_warnings(
                "fix #devboxes:app os=windows,macOS Fix it, then run the tests on Linux",
                windows
            ),
            [
                "fix: it asks for runs on macOS and Linux, and no member of #devboxes runs macOS or \
              Linux: alpha and beta run Windows"
            ]
        );
        assert!(os_warnings("fix #devboxes:app os=windows Fix it", windows).is_empty());
        let text = "fix #devboxes:app os=linux Fix it";
        assert!(os_warnings(text, [Some("windows"), Some("linux")]).is_empty());
        assert!(os_warnings(text, [Some("windows"), None]).is_empty());
        assert_eq!(
            os_warnings(
                "fix @alpha:app os=macos Fix it",
                [Some("linux"), Some("macos")]
            ),
            [
                "fix: it asks for runs on macOS, and no peer it may run on (alpha) runs macOS: alpha \
              runs Linux"
            ]
        );
    }

    /// `os=` takes linux, windows and macos, in any case, each once, and adds up when repeated;
    /// it refuses another name, and is only for steps a model runs: a sign-off, a pull request,
    /// team or `@workiq` step can't have it.
    #[test]
    fn the_os_option_takes_linux_windows_or_macos_on_steps_a_model_runs() {
        let plan = Plan::parse("fix #devboxes:app os=Linux,windows os=linux,macOS Fix it").unwrap();
        assert_eq!(plan.steps[0].os, ["linux", "windows", "macos"]);
        assert_eq!(plan.steps[0].prompt, "Fix it");
        let err = |text: &str| format!("{:#}", Plan::parse(text).unwrap_err());
        for (text, why) in [
            (
                "fix @w1:app os=beos Fix it",
                "os= takes linux, windows, macos, or a list a,b; got \"beos\"",
            ),
            (
                "ok approve @me os=linux Check it",
                "os= is for steps a model runs; step 'ok' is a person's sign-off",
            ),
            (
                "a @w1:app Do it\nship after a pr @w1:app os=linux",
                "it can't have os=",
            ),
            (
                "lead team @w1:app os=linux Do it",
                "os= is for steps a model runs; step 'lead' is a team step",
            ),
            (
                "ask @workiq os=linux What changed?",
                "os= is for steps a model runs; step 'ask' is answered by Work IQ",
            ),
        ] {
            let err = err(text);
            assert!(err.contains(why), "{text}: {err}");
        }
    }

    /// A clear request to run on a system warns as `os=` does (#2332): an instruction to run,
    /// rerun, build, check, reproduce or loop there, first in its clause, after "then", "must"
    /// or "make sure to", or after "and" in an instruction, with where it runs before it too, in
    /// a list item or in parentheses; and a run passing there that the step must make true.
    #[test]
    fn a_clear_request_to_run_on_a_system_warns() {
        let windows = [Some("windows"), Some("windows")];
        for request in [
            "Run the tests on Linux",
            "Fix the parser, then rerun it 200 times on Linux.",
            "Fix the parser and run the e2e tests on a Linux machine",
            "Run cargo test on the Linux devbox",
            "On Linux, run the e2e tests 100 times",
            "Reproduce the crash on Linux first (with the debug build)",
            "The new test must also run on Linux",
            "Make sure to build it under Linux",
            "Fix it (then check it on Linux)",
            "Make sure the tests pass on Linux",
            "It must work on Linux too",
            "Fix the parser.\n  - Loop the test until it fails on Linux",
        ] {
            assert_eq!(
                os_warnings(&format!("fix #devboxes:app {request}"), windows),
                [NO_LINUX],
                "{request}"
            );
        }
        // Each system it names, in the order it names them.
        assert_eq!(
            requested_systems("Run the tests on Linux, Windows and macOS"),
            ["linux", "windows", "macos"]
        );
        assert_eq!(
            requested_systems("On Windows and macOS: build it, then test it on Linux"),
            ["windows", "macos", "linux"]
        );
    }

    /// Prose that only mentions Windows, Linux or macOS asks for no runs there (#2332), so it
    /// warns of none, whatever system a squad's members run: where something fails, breaks or
    /// runs, a system named for what a run or test is about, in a clause of its own after a
    /// request, in an aside or a clause before an instruction that doesn't say where, or in a
    /// clause that says not to.
    #[test]
    fn prose_that_mentions_windows_linux_or_macos_doesnt_warn() {
        for prose in [
            "Fix the test that fails on Windows",
            "The tests fail on Windows because of CRLF line endings: fix the paths",
            "CI runs on Linux for every pull request, and the Windows tests run on main",
            "Keep paths portable: the e2e tests also run on Linux and macOS",
            "The build breaks on macOS",
            "The tests pass on Linux but fail on Windows",
            "The bug only shows when the tests run on macOS",
            "Test coverage on Linux is low: add tests for the parser",
            "Verify the notes on Windows support in the README",
            "Build on the Windows fix from #12",
            "Run the tests that fail on Linux",
            "Run the tests, which pass on Windows but not on macOS",
            "Run the e2e tests (they are flaky on Windows)",
            "The Windows tests (in windows.yml) run on main, and on a pull request labeled windows",
            "On Windows the sandbox stops Git's sh.exe, so run those tests through the check tool",
            "Don't run the loops on Linux or macOS",
        ] {
            for os in SYSTEMS {
                assert!(
                    os_warnings(&format!("fix #devboxes:app {prose}"), [Some(os), Some(os)])
                        .is_empty(),
                    "{prose}, on {os}"
                );
            }
        }
    }
}
