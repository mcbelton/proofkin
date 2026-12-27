//! A step pinned to a peer that stays away follows its squad (#1943): while its peer is offline,
//! on standby or asleep, a step a model runs that has no `or #squad` of its own waits its
//! `move-after=` minutes (default [`super::DEFAULT_MOVE_AFTER`]), then moves to its folder's
//! squad, as a step with that fallback would after waiting on its peer. `pin=strict` keeps it
//! waiting for its peer instead.

use std::collections::HashMap;

use super::{ANY_SQUAD, Fallback, Plan, Step, Target};
use crate::protocol::{Phase, Progress, Waiting};

/// Whether `step` follows its folder's squad when its peer stays away: a step a model runs,
/// pinned to a peer (not `@me`), with neither `or #squad` of its own nor `pin=strict`. Not a
/// sign-off, pull request, team, availability or `@workiq` step, as `or #squad` takes none.
pub(super) fn follows_squad(step: &Step) -> bool {
    matches!(&step.target, Target::Peer(peer) if peer != "me")
        && step.runs_model()
        && step.fallback.is_none()
        && !step.pin.strict
}

/// The squad `step` follows when its peer stays away: the one the plan's other steps in its
/// folder run on or fall back to (of several, the one most of them use, then the first),
/// else the one the folder's plan conventions name (`conventions`), else `#any`, whose members
/// are the peers that share the folder with the access the step needs.
pub(crate) fn squad_of(plan: &Plan, step: &Step, conventions: Option<&str>) -> String {
    let mut used: Vec<(&str, usize)> = Vec::new();
    let others = plan
        .steps
        .iter()
        .filter(|other| other.id != step.id && other.share == step.share);
    for other in others {
        let on = match &other.target {
            Target::Squad(squad) => Some(squad.as_str()),
            _ => None,
        };
        let fallback = other.fallback.as_ref().map(|f| f.squad.as_str());
        for squad in on.into_iter().chain(fallback) {
            match used.iter_mut().find(|(name, _)| *name == squad) {
                Some((_, count)) => *count += 1,
                None => used.push((squad, 1)),
            }
        }
    }
    let most = used.iter().fold(
        None,
        |best: Option<(&str, usize)>, &(name, count)| match best {
            Some((_, most)) if most >= count => best,
            _ => Some((name, count)),
        },
    );
    most.map(|(name, _)| name)
        .or(conventions)
        .unwrap_or(ANY_SQUAD)
        .to_owned()
}

/// Where each step of `plan` that follows its squad (see [`follows_squad`]) goes when its peer
/// stays away, as a fallback with its own `move-after=`, by step. `conventions` names the squad
/// of a step's folder's plan conventions.
pub(super) fn fallbacks(
    plan: &Plan,
    conventions: impl Fn(&Step) -> Option<String>,
) -> HashMap<String, Fallback> {
    plan.steps
        .iter()
        .filter(|step| follows_squad(step))
        .map(|step| {
            let squad = squad_of(plan, step, conventions(step).as_deref());
            let fallback = Fallback {
                squad,
                move_after: step.pin.move_after,
            };
            (step.id.clone(), fallback)
        })
        .collect()
}

/// Whether a step's card (`progress`) says it waits because its peer is away: not connected,
/// paused or on standby (its machine asleep drops its connection), or its connection dropped
/// while it was there. Not a wait for a free slot, a folder, its turn, a sign-off or its peer's
/// upgrade (#4163): its peer is there, only busy.
pub(super) fn peer_away(progress: &Progress) -> bool {
    matches!(progress.phase, Phase::PeerPaused | Phase::Reconnecting)
        && !matches!(progress.waiting, Some(Waiting::Signoff | Waiting::Upgrade))
}

/// What the card of a step whose peer `peer` isn't connected says while it waits for it
/// (#1943): why (`error`), and where it goes if its peer stays away.
pub(super) fn waiting_text(error: &anyhow::Error, peer: &str, fallback: &Fallback) -> String {
    format!(
        "{error:#}{THEN}{} if {peer} stays away for {}",
        fallback.squad,
        minutes(fallback.minutes())
    )
}

/// Where a waiting card's reason ends and where the step goes starts (see [`waiting_text`]).
const THEN: &str = "; it moves to #";

/// Why a step moved from its peer `peer` that stayed away for its `minutes` (#1943), to `squad`,
/// as its card said while it waited (`said`, without where it would go).
pub(super) fn moved_why(peer: &str, minutes_waited: u64, squad: &str, said: &str) -> String {
    let said = said.split(THEN).next().unwrap_or(said);
    format!(
        "{peer} stayed away for {}, so it moved to #{squad}: {said}",
        minutes(minutes_waited)
    )
}

fn minutes(n: u64) -> String {
    format!("{n} minute{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1943: a step pinned to a peer follows the squad its plan's other steps use in its
    /// folder (the one most of them use), else its folder's plan conventions' squad, else #any;
    /// a strict one, one with its own fallback and steps no model runs follow none.
    #[test]
    fn a_pinned_step_follows_its_folders_squad_else_the_conventions_else_any() {
        let plan = Plan::parse(
            "build @w1:app move-after=3 Build it\n\
             test after build #qa:app Test it\n\
             lint after build #devs:app Lint it\n\
             docs after build @w2:app or #devs Write docs\n\
             notes @w1:notes Write notes\n\
             strict @w1:app pin=strict Do it\n\
             mine @w1:app or #devs Do it\n\
             ok after build approve @w1 Check it\n\
             ship after build pr @w1:app",
        )
        .unwrap();
        let none = |_: &Step| None;
        let away = fallbacks(&plan, none);
        let squad = |id: &str| away.get(id).map(|f| (f.squad.as_str(), f.minutes()));
        // #qa comes first, but #devs is used most: lint runs on it, docs and mine fall back to it.
        assert_eq!(squad("build"), Some(("devs", 3)));
        assert_eq!(squad("notes"), Some(("any", 10)));
        for id in ["strict", "mine", "ok", "ship", "test"] {
            assert_eq!(squad(id), None, "{id} follows no squad");
        }
        let conventions = |step: &Step| (step.id == "notes").then(|| "writers".to_owned());
        let away = fallbacks(&plan, conventions);
        assert_eq!(away["notes"].squad, "writers");
        assert_eq!(
            away["build"].squad, "devs",
            "the plan's own squad comes first"
        );
    }

    /// Only a wait for its peer to come back counts toward a pinned step's move: not one for a
    /// free slot or a folder, nor for its owner's approval or its peer's upgrade (#4163).
    #[test]
    fn only_a_peer_away_counts_not_one_that_is_busy() {
        assert!(peer_away(&Progress::new(
            Phase::PeerPaused,
            "w1 is not connected"
        )));
        assert!(peer_away(&Progress::new(
            Phase::Reconnecting,
            "reconnecting"
        )));
        assert!(!peer_away(&Progress::new(
            Phase::Queued,
            "waiting for a slot"
        )));
        let approval = Progress {
            waiting: Some(Waiting::Signoff),
            ..Progress::new(Phase::PeerPaused, "waiting for your approval")
        };
        assert!(!peer_away(&approval));
        let upgrade = Progress {
            waiting: Some(Waiting::Upgrade),
            ..Progress::new(Phase::PeerPaused, "waits for w1 to upgrade")
        };
        assert!(!peer_away(&upgrade));
    }

    /// While its peer isn't connected, a pinned step's card says where it goes if the peer stays
    /// away; once moved, it says why, without where it would have gone.
    #[test]
    fn a_waiting_card_says_where_the_step_goes_and_its_move_says_why() {
        let fallback = Fallback {
            squad: "devs".into(),
            move_after: None,
        };
        let card = waiting_text(&anyhow::anyhow!("w1 is not connected"), "w1", &fallback);
        assert_eq!(
            card,
            "w1 is not connected; it moves to #devs if w1 stays away for 10 minutes"
        );
        assert_eq!(
            moved_why("w1", 10, "devs", &card),
            "w1 stayed away for 10 minutes, so it moved to #devs: w1 is not connected"
        );
    }
}
