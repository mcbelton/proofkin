//! A squad step isn't started on a member about to be away (#1943): the boss learns when each
//! peer is usually away (see [`crate::presence`]), and doesn't start a step on a member when
//! it is expected to outlast the time before that member's next usual absence, if another
//! member can take it. Its card says why. If no other member can, it starts as before.

use std::collections::BTreeMap;

use anyhow::Result;
use chrono::TimeZone;

use super::placement::Choice;
use super::{SquadStore, Step, Target};
use crate::agent::PeerInfo;
use crate::check_history::{CheckHistory, span};
use crate::presence::UsualAbsence;

/// What a step's model is expected to take before its checks run, in milliseconds.
const MODEL_MS: u64 = 30 * 60_000;

/// How long `step` is expected to take on `peer`, in milliseconds: [`MODEL_MS`] for its
/// model's work, at most its `timeout=`, and the time its checks typically take `peer` in its
/// folder, or, with no passing run of them there, the longest they typically take another of
/// `members`. Its timeout doesn't cap the time its checks take, which counts apart (#2004).
pub(super) fn expected_ms(
    step: &Step,
    peer: &str,
    members: &[&PeerInfo],
    history: &CheckHistory,
) -> u64 {
    let checks = history
        .typical(peer, step)
        .or_else(|| {
            members
                .iter()
                .filter_map(|member| history.typical(&member.name, step))
                .max()
        })
        .unwrap_or(0);
    let model = step.timeout.map_or(MODEL_MS, |seconds| {
        MODEL_MS.min(seconds.saturating_mul(1000))
    });
    model + checks
}

/// A member a step shouldn't start on, as its next usual absence is too near, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Leaving {
    pub name: String,
    pub why: String,
}

/// The connected members of `step`'s squad among `peers` that it is expected to outlast the
/// time before their next usual absence, as of `now` (Unix seconds) in `tz`, with `absences`
/// the times each peer is usually away, by endpoint ID. None for a step pinned to a peer.
pub(super) fn leaving<Tz: TimeZone>(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    history: &CheckHistory,
    absences: &BTreeMap<String, Vec<UsualAbsence>>,
    now: u64,
    tz: &Tz,
) -> Vec<Leaving> {
    let Target::Squad(squad) = &step.target else {
        return Vec::new();
    };
    if absences.is_empty() {
        return Vec::new();
    }
    let members = squads.online(squad, peers).unwrap_or_default();
    members
        .iter()
        .filter_map(|member| {
            let (absence, start) = absences
                .get(&member.id.to_string())?
                .iter()
                .filter_map(|absence| Some((absence, absence.next(now, tz)?.0)))
                .min_by_key(|(_, start)| *start)?;
            let expected = expected_ms(step, &member.name, &members, history);
            let left = start.saturating_sub(now).saturating_mul(1000);
            if left >= expected {
                return None;
            }
            let when = if start <= now {
                "which has started".to_owned()
            } else {
                format!("which starts in {}", span(left))
            };
            let why = format!(
                "it is usually away {} ({} of the last {} days), {when}, and this step should \
                 take about {}",
                absence.window(),
                absence.days,
                absence.of,
                span(expected)
            );
            Some(Leaving {
                name: member.name.clone(),
                why,
            })
        })
        .collect()
}

/// Where a step goes, with `choose` placing it among the peers it is given: among `peers`
/// but those `leaving`, if it can go to one of them, its choice saying why it left those out;
/// else among all of them, as before.
pub(super) fn around(
    peers: &[PeerInfo],
    leaving: &[Leaving],
    choose: impl Fn(&[PeerInfo]) -> Result<Choice>,
) -> Result<Choice> {
    if leaving.is_empty() {
        return choose(peers);
    }
    let staying: Vec<PeerInfo> = peers
        .iter()
        .filter(|peer| !leaving.iter().any(|leaving| leaving.name == peer.name))
        .cloned()
        .collect();
    let Ok(mut choice) = choose(&staying) else {
        return choose(peers);
    };
    let skipped: Vec<String> = leaving
        .iter()
        .map(|leaving| format!("{} skipped: {}", leaving.name, leaving.why))
        .collect();
    let skipped = skipped.join("; ");
    choice.why = Some(match choice.why.take() {
        Some(why) => format!("{why}; {skipped}"),
        None => format!("on {}: {skipped}", choice.peer.name),
    });
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_history::testing::{run, step as ran};
    use crate::plan::Plan;
    use crate::plan::placement::choose_peer;
    use crate::plan::testing::checked_peers;
    use chrono::Utc;
    use std::collections::HashMap;

    /// 00:00 UTC on 10 December 2026.
    const MIDNIGHT: u64 = 1_796_860_800;

    /// Issue #1943: w1 is usually away 00:20–06:00. At 23:30 a step expected to take an hour
    /// and ten minutes there (its model's half hour, and its test check's usual 40 minutes)
    /// isn't started on it while w2 is free: its card says why. A short step still goes to w1,
    /// as does the long one at noon, and when w1 is the only member that can take it, as
    /// before; a step pinned to w1 stays pinned.
    #[test]
    fn a_long_step_isnt_started_on_a_peer_just_before_its_learned_absence() {
        let peers = checked_peers(&["w1", "w2"]);
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        squads.set("solo", vec!["w1".into()]).unwrap();
        let night = MIDNIGHT + 86_400;
        let evening = night - 30 * 60;
        let history = CheckHistory::of_runs(
            &[run(vec![
                ran("w1", "app", evening - 3_600, &[("test", 2_400, Some(0))]),
                ran("w2", "app", evening - 3_600, &[("test", 2_700, Some(0))]),
            ])],
            evening,
        );
        let absences = BTreeMap::from([(
            peers[0].id.to_string(),
            vec![UsualAbsence {
                start_minute: 20,
                end_minute: 6 * 60,
                days: 6,
                of: 7,
            }],
        )]);
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let busy = HashMap::new();
        let placed = |step: &Step, now: u64| {
            let leaving = leaving(step, &peers, &squads, &history, &absences, now, &Utc);
            let choice = around(&peers, &leaving, |peers| {
                choose_peer(step, peers, &squads, &busy, None, &history)
            })
            .unwrap();
            (choice.peer.name, choice.why)
        };
        let build = parse("build #dev:app verify=test Build it");
        assert_eq!(
            placed(&build, evening),
            (
                "w2".to_owned(),
                Some(
                    "on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the last 7 days), \
                     which starts in 50 min, and this step should take about 1 h 10 min"
                        .to_owned()
                )
            )
        );
        assert_eq!(
            placed(&build, night + 3_600),
            (
                "w2".to_owned(),
                Some(
                    "on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the last 7 days), \
                     which has started, and this step should take about 1 h 10 min"
                        .to_owned()
                )
            ),
            "connected while it is usually away"
        );
        let usual = ("w1".to_owned(), None);
        assert_eq!(
            placed(&build, night - 12 * 3_600),
            usual,
            "at noon its checks are quicker on w1"
        );
        assert_eq!(
            placed(&parse("note #dev:app Write a note"), evening),
            usual,
            "a step without checks should take half an hour"
        );
        assert_eq!(
            placed(
                &parse("build #dev:app verify=test timeout=5m Build it"),
                evening
            ),
            usual,
            "its timeout is shorter than its model's half hour"
        );
        assert_eq!(
            placed(&parse("build #solo:app verify=test Build it"), evening),
            usual,
            "no other member can take it"
        );
        let pinned = parse("build @w1:app verify=test Build it");
        assert_eq!(
            leaving(&pinned, &peers, &squads, &history, &absences, evening, &Utc),
            vec![]
        );
    }

    /// Issue #2004: a step's checks count apart from its `timeout=`, so its timeout caps only
    /// its model's half hour of the time it should take. w1 is usually away from 00:20, and
    /// its test check typically takes it 25 minutes: at 23:40, a step with `timeout=20m`
    /// should take 45 minutes there, not 20, so it isn't started on w1, which leaves in 40.
    #[test]
    fn a_steps_timeout_doesnt_cap_the_time_its_checks_should_take() {
        let peers = checked_peers(&["w1", "w2"]);
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        let now = MIDNIGHT + 86_400 - 20 * 60;
        let history = CheckHistory::of_runs(
            &[run(vec![ran(
                "w1",
                "app",
                now - 3_600,
                &[("test", 1_500, Some(0))],
            )])],
            now,
        );
        let absences = BTreeMap::from([(
            peers[0].id.to_string(),
            vec![UsualAbsence {
                start_minute: 20,
                end_minute: 6 * 60,
                days: 6,
                of: 7,
            }],
        )]);
        let step = Plan::parse("build #dev:app verify=test timeout=20m Build it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            leaving(&step, &peers, &squads, &history, &absences, now, &Utc),
            vec![Leaving {
                name: "w1".to_owned(),
                why: "it is usually away 00:20–06:00 (6 of the last 7 days), which starts in \
                      40 min, and this step should take about 45 min"
                    .to_owned(),
            }]
        );
    }
}
