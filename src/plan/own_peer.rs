//! Steps for the owner's own peer (#3053): a step pinned with `pin=own` goes to the peer it names
//! only while that peer is the owner's own (see [`crate::trust::TrustStore::owns`]), never to
//! another person's worker. The plan check refuses it elsewhere, and placement checks again, by
//! the allowlist as it is then, each time the step is sent. Such a step may hold Microsoft 365
//! content in its task, so it goes only to a company-managed machine too (#2311, see
//! [`super::managed`]), it never moves to another member, and Move to… refuses it. With
//! `pin=own:devboxes` its peer must be in squad #devboxes then too.
//!
//! A step that comes after such a step, directly or through others, gets its task and results:
//! it goes only to the owner's own peers on company-managed machines as well (see [`kept`]).
//! A task sent is checked once more before it is sent again to a peer that connects again, or
//! after this agent restarted (see [`send_check`]).
//!
//! The Inbox's repository-question handler sends a question's conversation this way, to the
//! member [`own_member`] picks.

use std::fmt;
use std::sync::Arc;

use iroh::EndpointId;

use super::checking::unable;
use super::live_squads::LiveSquads;
use super::{Plan, Recipients, RunContext, SquadStore, Step, Target, admits_step, ancestors};
use crate::agent::{PeerInfo, SendCheck};
use crate::work_guard::{M365_STAYS, not_managed};

/// Why a step that comes after a `pin=own` step doesn't go to a peer: "bob is ...".
pub(super) const NOT_OWN: &str =
    "not your own peer; the results of a pin=own step stay on your own peers";

/// Whether `step` goes only to the owner's own peers: it is `pin=own`, or it comes after a step
/// of `plan` that is, directly or through others, whose task and results it gets.
pub(super) fn kept(plan: &Plan, step: &Step) -> bool {
    step.pin.own || {
        let earlier = ancestors(plan, &step.id);
        plan.steps
            .iter()
            .any(|before| before.pin.own && earlier.contains(&before.id))
    }
}

/// Why `step`, one for the owner's own peer (`pin=own`), doesn't go to `peer`, if it doesn't:
/// `peer` isn't the owner's own, as `recipients` tell, or isn't in the squad of `squads` that
/// `pin=own:squad` names. None for any other step.
pub(super) fn refusal(
    step: &Step,
    peer: &PeerInfo,
    recipients: &Recipients,
    squads: &SquadStore,
) -> Option<String> {
    pinned_off(step, &peer.name, &peer.id, recipients, squads)
}

/// [`refusal`] for the peer `name` (`id`), connected or not.
pub(super) fn pinned_off(
    step: &Step,
    name: &str,
    id: &EndpointId,
    recipients: &Recipients,
    squads: &SquadStore,
) -> Option<String> {
    if !step.pin.own {
        return None;
    }
    if !recipients.trust.owns(&recipients.own, id) {
        return Some(format!(
            "{name} isn't your own peer, and pin=own keeps the step on one of yours"
        ));
    }
    let squad = step.pin.squad.as_deref()?;
    let member = squads.is_any(squad)
        || squads
            .get(squad)
            .is_some_and(|squad| squad.members.iter().any(|member| member == name));
    (!member).then(|| {
        format!("{name} isn't in #{squad}, and pin=own:{squad} keeps the step on a member of it")
    })
}

/// What tells whether the task of `step`, sent to the peer `name` (`id`), may be sent to it
/// again, by the allowlist, the owner's profile and the `live` squads as they are then: a step
/// [`kept`] for the owner's own peers goes to no peer that isn't one any more, nor whose machine
/// isn't company-managed. None for any other step.
pub(super) fn send_check(
    plan: &Plan,
    step: &Step,
    name: &str,
    id: EndpointId,
    ctx: &RunContext,
    live: &Arc<LiveSquads>,
) -> Option<SendCheck> {
    if !kept(plan, step) {
        return None;
    }
    let (step, name, live) = (step.clone(), name.to_owned(), live.clone());
    let (profile, recipients) = (ctx.owner_profile.clone(), ctx.recipients.clone());
    Some(Arc::new(move |trust| {
        let recipients = as_now(trust.clone(), &recipients, profile.as_ref());
        if let Some(why) = pinned_off(&step, &name, &id, &recipients, &live.now()) {
            return Some(why);
        }
        if !recipients.trust.owns(&recipients.own, &id) {
            return Some(format!("{name} is {NOT_OWN}"));
        }
        not_managed(recipients.trust.management_by_id(&id))
            .map(|machine| format!("{name} is {machine}; {M365_STAYS}"))
    }))
}

/// `recipients` with the allowlist `trust`, and who is the owner's own by `profile`, the
/// owner's, as it is saved now: one that can't be read makes no peer the owner's own by its
/// account. Without a profile, as `recipients` have it.
pub(super) fn as_now(
    trust: crate::trust::TrustStore,
    recipients: &Recipients,
    profile: Option<&crate::profile::Profile>,
) -> Recipients {
    Recipients {
        trust,
        own: match profile {
            Some(profile) => crate::trust::Own::now(profile),
            None => recipients.own.clone(),
        },
        ..recipients.clone()
    }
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
/// turn there. One whose folder of the step's is in another repository than `repo`
/// (`host/slug`) can't run it; one that doesn't say comes after those that do. Else why there
/// is none.
pub fn own_member(
    step: &Step,
    repo: &str,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Result<String, NoOwnPeer> {
    // Whether the member's folder is in `repo`; none when it doesn't say.
    let in_repo = |peer: &PeerInfo| {
        let folder = step.share.as_deref()?;
        let share = peer.shares.iter().find(|share| share.name == folder)?;
        let (host, slug) = share.repo_parts()?;
        Some(format!("{host}/{slug}").eq_ignore_ascii_case(repo))
    };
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
            peer.pause().is_none()
                && admits_step(peer, step)
                && unable(step, peer).is_none()
                && in_repo(peer) != Some(false)
        })
        .min_by_key(|peer| {
            let busy = peer
                .load
                .map_or(0, |load| u64::from(load.running) + u64::from(load.queued));
            (in_repo(peer).is_none(), busy, peer.name.clone())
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

    /// The repository the questions of these tests are about.
    const WIDGETS: &str = "github.com/contoso-labs/widgets";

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
        let pick = |peers: &[PeerInfo]| own_member(&ask, WIDGETS, peers, &squads, &recipients);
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

    /// A member whose folder of that name is in another repository isn't picked, though it is the
    /// least busy: the task would run in the wrong code. One in the question's repository goes
    /// before one that doesn't say, which goes when it is the only one left.
    #[test]
    fn a_member_whose_folder_is_in_another_repository_isnt_picked_for_the_question() {
        let ask = step("answer #devs:app access=read Answer it");
        let (mut peers, squads, recipients) = squad(&[
            ("mine1", true, Management::Managed),
            ("mine2", true, Management::Managed),
            ("mine3", true, Management::Managed),
        ]);
        peers[0].shares[0].repo = Some("contoso-labs/gadgets".into());
        peers[2].shares[0].repo = Some("Contoso-Labs/Widgets".into());
        peers[2].load = busy(2, false);
        let pick = |peers: &[PeerInfo]| own_member(&ask, WIDGETS, peers, &squads, &recipients);
        assert_eq!(pick(&peers), Ok("mine3".into()), "in it, however busy");
        assert_eq!(pick(&peers[..2]), Ok("mine2".into()), "it doesn't say");
        assert_eq!(pick(&peers[..1]), Err(NoOwnPeer::Unable));
    }

    /// What may go to the owner's own peers only is checked again before it is sent again, by
    /// what is saved then: not to a peer that left `pin=own:squad`'s squad, is on a machine that
    /// isn't company-managed any more, or was the owner's own only by the GitHub account their
    /// profile had, nor while the profile can't be read. The same holds for a step after it, but
    /// for the squad; a step that comes after none has no such check.
    #[test]
    fn a_task_for_the_owners_own_peers_is_sent_again_only_while_its_peer_may_get_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(dir.path(), "alice").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        profile.set_github("alice", "github.com").unwrap();
        let (_, squads, mut started) = squad(&[("mine", false, Management::Managed)]);
        let mine = started.trust.peers[0].id;
        let account = crate::trust::GithubAccount::parse("github.com/alice").unwrap();
        started.trust.prove(&mine, &account, 1);
        started.own = crate::trust::Own::now(&profile);
        assert!(started.trust.owns(&started.own, &mine));
        let trust = started.trust.clone();
        let path = dir.path().join("squads.json");
        squads.save(&path).unwrap();
        let live = Arc::new(LiveSquads::new(&squads, Some(path.clone())));
        let ctx = RunContext {
            recipients: started,
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let plan = Plan::parse(
            "ask @mine:app pin=own:devs Answer it\n\
             sum after ask @mine:app Sum it up\n\
             other @mine:app Something else",
        )
        .unwrap();
        let check = |n: usize| send_check(&plan, &plan.steps[n], "mine", mine, &ctx, &live);
        assert!(check(2).is_none());
        let (ask, sum) = (check(0).unwrap(), check(1).unwrap());
        assert_eq!((ask(&trust), sum(&trust)), (None, None));

        let mut left = SquadStore::default();
        left.set("devs", vec!["bob".into()]).unwrap();
        left.save(&path).unwrap();
        assert_eq!(
            ask(&trust).unwrap(),
            "mine isn't in #devs, and pin=own:devs keeps the step on a member of it"
        );
        assert_eq!(sum(&trust), None);
        squads.save(&path).unwrap();
        assert_eq!(ask(&trust), None);

        let mut unmanaged = trust.clone();
        crate::plan::testing::told_machine(&mut unmanaged, &mine, Management::Personal);
        for check in [&ask, &sum] {
            let why = check(&unmanaged).unwrap();
            assert!(why.starts_with("mine is a personal machine; "), "{why}");
        }

        let refused = || {
            assert_eq!(
                ask(&trust).unwrap(),
                "mine isn't your own peer, and pin=own keeps the step on one of yours"
            );
            assert_eq!(sum(&trust).unwrap(), format!("mine is {NOT_OWN}"));
        };
        profile.set_github("alice-at-work", "github.com").unwrap();
        refused();
        profile.set_github("alice", "github.com").unwrap();
        assert_eq!((ask(&trust), sum(&trust)), (None, None));
        std::fs::write(profile.dir.join("profile.json"), "{ not json").unwrap();
        refused();
    }

    /// The plan check keeps `pin=own:squad` on a member of that squad, and a step that comes
    /// after a `pin=own` one, directly or through others, whose task and results it gets, on the
    /// owner's own peers on company-managed machines: pinned, or by its squad.
    #[test]
    fn the_plan_check_keeps_what_comes_after_a_pin_own_step_on_the_owners_own_peers() {
        let (peers, mut squads, recipients) = squad(&[
            ("bob", false, Management::Managed),
            ("home", true, Management::Personal),
            ("mine", true, Management::Managed),
        ]);
        squads.set("others", vec!["bob".into()]).unwrap();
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
        let none = Vec::<String>::new();
        assert_eq!(errors("a @mine:app pin=own:devs Answer it"), none);
        assert_eq!(
            errors("a @mine:app pin=own:others Answer it"),
            ["mine isn't in #others, and pin=own:others keeps the step on a member of it"]
        );
        let after = |rest: &str| errors(&format!("a @mine:app pin=own Answer it\n{rest}"));
        let not_own = format!("bob is {NOT_OWN}");
        assert_eq!(after("b after a @bob:app Sum it up"), [not_own.as_str()]);
        assert_eq!(
            after("b after a @mine:app Sum it up\nc after b @bob:app Check it"),
            [not_own],
            "through another step"
        );
        assert_eq!(
            after("b after a #others:app Sum it up"),
            [format!(
                "no online member of #others that can run it is one of your own peers on a \
                 managed machine: bob skipped: {NOT_OWN}"
            )]
        );
        let unmanaged = after("b after a @home:app Sum it up");
        assert!(
            unmanaged.len() == 1 && unmanaged[0].starts_with("home is a personal machine"),
            "{unmanaged:?}"
        );
        assert_eq!(after("b after a @mine:app Sum it up"), none);
        assert_eq!(after("b after a #devs:app Sum it up"), none);
        assert_eq!(after("b @bob:app Something else"), none, "not after it");
        assert_eq!(
            errors("a @mine:app pin=strict Answer it\nb after a @bob:app Sum it up"),
            none
        );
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
