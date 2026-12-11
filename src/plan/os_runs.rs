//! Steps whose text asks for runs on an operating system no peer they may run on runs
//! (#1781): "200-run loops on Linux and Windows" for a squad of Windows machines. The plan
//! check warns of them, naming the system and the squad, by the system each member last
//! reported (see [`crate::trust::TrustStore::os`]). A member whose system isn't known might
//! run it, so it warns only when every member's is known.

use std::collections::BTreeSet;

use super::checking::Problem;
use super::parsing::without_code_spans;
use super::{Plan, Recipients, SquadStore, Step, Target};
use crate::agent::PeerInfo;

/// Words that ask for runs, tests or builds in a sentence that names where.
const RUN_WORDS: &[&str] = &[
    "run",
    "runs",
    "running",
    "rerun",
    "reruns",
    "loop",
    "loops",
    "looping",
    "test",
    "tests",
    "testing",
    "build",
    "builds",
    "execute",
    "reproduce",
];

/// Words that say a sentence asks for no such runs.
const NOT_WORDS: &[&str] = &["not", "don", "never", "skip"];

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

/// The systems `text` asks for runs on, as peers report them, in the order it names them:
/// those named after "on" or "under" in a sentence that asks for runs, tests or builds
/// ("200-run loops on Linux and Windows", "run the tests on macOS"). A system named otherwise
/// ("fix the Linux build", "Windows paths") is no request, nor is one in a sentence that
/// says not to, nor an example in backticks.
pub(super) fn requested_systems(text: &str) -> Vec<&'static str> {
    let prose = without_code_spans(text);
    let mut found: Vec<&'static str> = Vec::new();
    for sentence in prose.split(['.', '!', '?', ';', '\n']) {
        let words: Vec<&str> = sentence
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        if !lower.iter().any(|w| RUN_WORDS.contains(&w.as_str()))
            || lower.iter().any(|w| NOT_WORDS.contains(&w.as_str()))
        {
            continue;
        }
        for (at, word) in lower.iter().enumerate() {
            if word != "on" && word != "under" {
                continue;
            }
            for next in &words[at + 1..] {
                if let Some(os) = system_named(next) {
                    if !found.contains(&os) {
                        found.push(os);
                    }
                } else if !matches!(
                    next.to_lowercase().as_str(),
                    "and" | "or" | "both" | "either" | "each"
                ) {
                    break;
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

/// Warnings for the steps of `plan` whose text asks for runs on a system no peer they may run
/// on runs, by the system each last reported, naming the system and the squad: a sign-off's,
/// by the peers of the steps it checks. None when a member's system isn't known.
pub(super) fn warnings(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<Problem> {
    let mut problems = Vec::new();
    for step in plan.steps.iter().filter(|s| s.availability.is_none()) {
        let asked = requested_systems(&step.prompt);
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
}
