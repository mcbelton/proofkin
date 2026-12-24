//! Steps for the owner's own peer (#3053): a step pinned with `pin=own` goes to the peer it names
//! only while that peer is the owner's own (see [`crate::trust::TrustStore::owns`]), never to
//! another person's worker. The plan check refuses it elsewhere, and placement checks again, by
//! the allowlist as it is then, each time the step is sent. Such a step may hold Microsoft 365
//! content in its task, so it goes only to a company-managed machine too (#2311, see
//! [`super::managed`]), it never moves to another member, and Move to… refuses it.
//!
//! The Inbox's repository-question handler sends a question's conversation this way, to the
//! member [`own_member`] picks.

use std::fmt;

use super::checking::unable;
use super::{Recipients, SquadStore, Step, Target, admits_step};
use crate::agent::PeerInfo;
use crate::work_guard::not_managed;

/// Why `step`, one for the owner's own peer (`pin=own`), doesn't go to `peer`, if it doesn't:
/// `peer` isn't the owner's own, as `recipients` tell. None for any other step.
pub(super) fn refusal(step: &Step, peer: &PeerInfo, recipients: &Recipients) -> Option<String> {
    let kept = step.pin.own && !recipients.trust.owns(&recipients.own, &peer.id);
    kept.then(|| {
        format!(
            "{} isn't your own peer, and pin=own keeps the step on one of yours",
            peer.name
        )
    })
}

/// Why no member of a squad can be given what goes only to the owner's own peer (see
/// [`own_member`]). In words that name no peer, as another person's worker may read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoOwnPeer {
    /// No connected member is the owner's own peer.
    None,
    /// Some are, but none on a company-managed machine.
    Unmanaged,
    /// Some are, on a managed machine, but none can run the step now.
    Unable,
}

impl fmt::Display for NoOwnPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "no connected member of the squad is the owner's own peer",
            Self::Unmanaged => {
                "no connected member of the squad that is the owner's own peer is on a \
                 company-managed machine"
            }
            Self::Unable => {
                "no member of the squad that is the owner's own peer can run the task now"
            }
        })
    }
}

/// The member of `step`'s squad that is the owner's own peer and can run it, as `recipients` and
/// the connected `peers` tell: on a company-managed machine, not paused, and the least busy of
/// them, then the first by name. A member whose slots are all taken counts: the step waits its
/// turn there. Else why there is none.
pub fn own_member(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Result<String, NoOwnPeer> {
    let members = match &step.target {
        Target::Squad(squad) => squads.online(squad, peers).unwrap_or_default(),
        Target::Peer(_) | Target::Workiq => Vec::new(),
    };
    let trust = &recipients.trust;
    let own: Vec<&PeerInfo> = members
        .into_iter()
        .filter(|peer| trust.owns(&recipients.own, &peer.id))
        .collect();
    if own.is_empty() {
        return Err(NoOwnPeer::None);
    }
    let managed: Vec<&PeerInfo> = own
        .into_iter()
        .filter(|peer| not_managed(trust.management_by_id(&peer.id)).is_none())
        .collect();
    if managed.is_empty() {
        return Err(NoOwnPeer::Unmanaged);
    }
    managed
        .into_iter()
        .filter(|peer| {
            peer.pause().is_none() && admits_step(peer, step) && unable(step, peer).is_none()
        })
        .min_by_key(|peer| {
            let busy = peer
                .load
                .map_or(0, |load| u64::from(load.running) + u64::from(load.queued));
            (busy, peer.name.clone())
        })
        .map(|peer| peer.name.clone())
        .ok_or(NoOwnPeer::Unable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::PeerLoad;
    use crate::device::Management;
    use crate::knowledge::KnowledgeBase;
    use crate::llm::Provider;
    use crate::plan::testing::{any_peer, told_machines};
    use crate::plan::{Plan, move_refusal, preflight};
    use crate::skills::Skills;

    /// Squad #devs of `members`: each its name, whether it is the owner's own peer, and its
    /// machine. Each shares folder "app".
    fn squad(members: &[(&str, bool, Management)]) -> (Vec<PeerInfo>, SquadStore, Recipients) {
        let machines: Vec<_> = members.iter().map(|(name, _, m)| (*name, *m)).collect();
        let (trust, ids) = told_machines(&machines);
        let peers: Vec<PeerInfo> = members
            .iter()
            .zip(&ids)
            .map(|((name, ..), id)| {
                let mut peer = any_peer(name, vec![Provider::Copilot], &["app"]);
                peer.id = *id;
                peer
            })
            .collect();
        let own = members
            .iter()
            .zip(&ids)
            .filter_map(|((_, own, _), id)| own.then_some(*id))
            .collect();
        let mut squads = SquadStore::default();
        squads
            .set("devs", peers.iter().map(|p| p.name.clone()).collect())
            .unwrap();
        (peers, squads, Recipients::new(trust, own))
    }

    fn step(text: &str) -> Step {
        Plan::parse(text).unwrap().steps.remove(0)
    }

    fn busy(running: u32, paused: bool) -> Option<PeerLoad> {
        Some(PeerLoad {
            running,
            slots: 2,
            paused,
            ..PeerLoad::default()
        })
    }

    /// The member picked is the owner's own peer on a company-managed machine, the least busy
    /// that can run the step, never another person's worker however idle. With none, the reason
    /// says which of the three it is.
    #[test]
    fn only_the_owners_own_peer_on_a_managed_machine_is_picked_or_the_reason_says_why_not() {
        let ask = step("answer #devs:app access=read Answer it");
        let (mut peers, squads, recipients) = squad(&[
            ("bob", false, Management::Managed),
            ("home", true, Management::Personal),
            ("mine1", true, Management::Managed),
            ("mine2", true, Management::Managed),
        ]);
        let pick = |peers: &[PeerInfo]| own_member(&ask, peers, &squads, &recipients);
        assert_eq!(pick(&peers), Ok("mine1".into()), "the first by name");
        peers[2].load = busy(2, false);
        assert_eq!(pick(&peers), Ok("mine2".into()), "the least busy");
        peers[3].load = busy(0, true);
        assert_eq!(pick(&peers), Ok("mine1".into()), "not a paused one");
        peers[2].shares.clear();
        assert_eq!(pick(&peers), Err(NoOwnPeer::Unable));
        assert_eq!(pick(&peers[..2]), Err(NoOwnPeer::Unmanaged));
        assert_eq!(pick(&peers[..1]), Err(NoOwnPeer::None));
    }

    /// The plan check refuses `pin=own` on another person's peer, and on the owner's own on a
    /// machine that isn't company-managed, and passes it on the owner's own managed one. Move
    /// to… never takes such a step off its peer.
    #[test]
    fn the_plan_check_and_move_to_keep_pin_own_on_the_owners_own_managed_peer() {
        let (peers, squads, recipients) = squad(&[
            ("bob", false, Management::Managed),
            ("home", true, Management::Personal),
            ("mine", true, Management::Managed),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let errors = |text: &str| -> Vec<String> {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &recipients)
                .into_iter()
                .filter(|p| p.error)
                .map(|p| p.message)
                .collect()
        };
        let others = errors("answer @bob:app pin=own Answer it");
        assert_eq!(
            others,
            ["bob isn't your own peer, and pin=own keeps the step on one of yours"]
        );
        let unmanaged = errors("answer @home:app pin=own Answer it");
        assert!(
            unmanaged.len() == 1 && unmanaged[0].starts_with("home is a personal machine"),
            "{unmanaged:?}"
        );
        assert_eq!(
            errors("answer @mine:app pin=own Answer it"),
            Vec::<String>::new()
        );
        assert_eq!(
            errors("answer @bob:app pin=strict Answer it"),
            Vec::<String>::new(),
            "pin=strict asks nothing of whose peer it is"
        );
        let plan = Plan::parse("answer @mine:app pin=own Answer it").unwrap();
        let moved = move_refusal(
            &plan,
            &plan.steps[0],
            &Target::Peer("bob".into()),
            &peers,
            &squads,
            None,
        );
        assert_eq!(
            moved.as_deref(),
            Some("step answer can't move: pin=own keeps it on the peer it names")
        );
    }
}
