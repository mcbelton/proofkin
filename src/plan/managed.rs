//! Work stays on company-managed machines (#2311, see [`crate::work_guard`]): a step in a work
//! repository's folder, or one that carries Microsoft 365 content (a `workiq=` step, one given
//! the results of a `@workiq` step, or work holding Microsoft 365 labels), never goes to a member
//! whose machine is personal or not known to be managed, by what its hello last told (see
//! [`crate::trust::TrustStore::management_by_id`]). A squad step skips such members, and its card
//! says why; one pinned to such a member fails, saying why, as the plan check refuses it (see
//! [`super::preflight`]). Personal and open-source work goes to any member, as before.

use anyhow::{Result, anyhow, bail};

use super::placement::{Choice, PausedSquad, pause_wait, waits_for_member};
use super::{Recipients, SquadStore, Step, Target};
use crate::agent::PeerInfo;
use crate::device::Management;
use crate::work_guard::{M365_STAYS, WORK_REPOS_STAY, not_managed};

/// Why `step` doesn't go to `peer`, if it doesn't: `peer`'s machine isn't company-managed, and
/// the step carries Microsoft 365 content (`m365`), or its folder there is a work repository's,
/// as `recipients` tell. "a personal machine; work repositories stay on managed machines".
pub(super) fn refusal(
    step: &Step,
    peer: &PeerInfo,
    recipients: &Recipients,
    m365: bool,
) -> Option<String> {
    let machine = not_managed(recipients.trust.management_by_id(&peer.id))?;
    if m365 {
        return Some(format!("{machine}; {M365_STAYS}"));
    }
    let folder = step.share.as_deref()?;
    let (host, slug) = peer
        .shares
        .iter()
        .find(|s| s.name == folder)?
        .repo_parts()?;
    recipients.work.reason(host, slug)?;
    Some(format!("{machine}; {WORK_REPOS_STAY}"))
}

/// Why the plan check refuses `step` pinned to `peer` (#2311), if it does: `peer`'s machine isn't
/// company-managed, and the step carries Microsoft 365 content (`m365`), or its folder there is
/// a work repository's, as `recipients` tell. Says which, why the repository is a work one, and
/// what to do.
pub(super) fn pinned_refusal(
    step: &Step,
    peer: &PeerInfo,
    recipients: &Recipients,
    m365: bool,
) -> Option<String> {
    let management = recipients.trust.management_by_id(&peer.id);
    let machine = not_managed(management)?;
    let what = if m365 {
        format!("the step carries Microsoft 365 content: {M365_STAYS}")
    } else {
        let folder = step.share.as_deref()?;
        let (host, slug) = peer
            .shares
            .iter()
            .find(|s| s.name == folder)?
            .repo_parts()?;
        let reason = recipients.work.reason(host, slug)?;
        format!("folder '{folder}' there is a work repository ({reason}): {WORK_REPOS_STAY}")
    };
    let name = &peer.name;
    let fix = match management {
        Management::Unknown => format!(
            ", or, if {name}'s machine is company-managed, run `proofkin agent device managed` \
             there and start its agent again"
        ),
        _ => String::new(),
    };
    Some(format!(
        "{name} is {machine}, and {what}. Pin the step to a member on a managed machine{fix}."
    ))
}

/// A member a step doesn't go to, and why (see [`refusal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptOff {
    pub name: String,
    pub why: String,
}

/// The connected peers among `peers` that `step` would go to but doesn't, by [`refusal`]: the
/// peer it is pinned to, or the online members of its squad.
pub(super) fn kept_off(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
    m365: bool,
) -> Vec<KeptOff> {
    let members: Vec<&PeerInfo> = match &step.target {
        Target::Peer(name) => peers.iter().filter(|p| &p.name == name).collect(),
        Target::Squad(name) => squads.online(name, peers).unwrap_or_default(),
        Target::Workiq => Vec::new(),
    };
    members
        .into_iter()
        .filter_map(|peer| {
            Some(KeptOff {
                name: peer.name.clone(),
                why: refusal(step, peer, recipients, m365)?,
            })
        })
        .collect()
}

/// Where `step` goes, with `choose` placing it among the peers it is given: never to one of
/// `kept_off`. A step pinned to one fails, saying why. A squad step goes to another member, its
/// choice saying which members it skipped and why; while no other online member of its squad
/// can take it, it waits for one, saying why.
pub(super) fn around(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kept_off: &[KeptOff],
    choose: impl Fn(&[PeerInfo]) -> Result<Choice>,
) -> Result<Choice> {
    let Some(first) = kept_off.first() else {
        return choose(peers);
    };
    let Target::Squad(squad) = &step.target else {
        bail!("{} is {}", first.name, first.why);
    };
    let skipped: Vec<String> = kept_off
        .iter()
        .map(|off| format!("{} skipped: {}", off.name, off.why))
        .collect();
    let skipped = skipped.join("; ");
    let others: Vec<PeerInfo> = peers
        .iter()
        .filter(|peer| !kept_off.iter().any(|off| off.name == peer.name))
        .cloned()
        .collect();
    if squads
        .online(squad, &others)
        .is_none_or(|online| online.is_empty())
    {
        return Err(PausedSquad(format!(
            "waiting for a member of #{squad} on a managed machine: {skipped}"
        ))
        .into());
    }
    match choose(&others) {
        Ok(mut choice) => {
            choice.why = Some(match choice.why.take() {
                Some(why) => format!("{why}; {skipped}"),
                None => format!("on {}: {skipped}", choice.peer.name),
            });
            Ok(choice)
        }
        // It waits for one of the others, saying for what.
        Err(error) if pause_wait(&error).is_some() || waits_for_member(&error) => Err(error),
        Err(error) => Err(anyhow!("{error:#}; {skipped}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::KnowledgeBase;
    use crate::llm::Provider;
    use crate::plan::testing::{any_peer, told_machine};
    use crate::plan::{Plan, preflight};
    use crate::skills::Skills;
    use crate::trust::{TrustStore, TrustedPeer};

    /// The owner's digital workers belton-devbox-ai, on a personal machine, devbox2, on a managed
    /// one, and devbox4, whose hello told nothing of its machine, each sharing its data folder,
    /// folder "blog", a clone of github.com's alice/blog, and folder "app", a clone of `repo`
    /// (as a folder's agent reports it); squads #devs of belton-devbox-ai and devbox2 and #home
    /// of belton-devbox-ai alone. As the owner's own, no grant keeps Microsoft 365 content from
    /// them.
    struct Members {
        peers: Vec<PeerInfo>,
        squads: SquadStore,
        recipients: Recipients,
        kb: KnowledgeBase,
        skills: Skills,
        _dir: tempfile::TempDir,
    }

    fn members(repo: &str) -> Members {
        let dir = tempfile::tempdir().unwrap();
        let shares = ["app", "blog", crate::shares::DATA_SHARE];
        let mut peers: Vec<PeerInfo> = ["belton-devbox-ai", "devbox2", "devbox4"]
            .into_iter()
            .map(|name| any_peer(name, vec![Provider::Copilot], &shares))
            .collect();
        let mut trust = TrustStore::default();
        for peer in &mut peers {
            peer.shares[0].repo = Some(repo.into());
            peer.shares[1].repo = Some("alice/blog".into());
            let entry = serde_json::json!({ "name": peer.name, "id": peer.id });
            trust
                .peers
                .push(serde_json::from_value::<TrustedPeer>(entry).unwrap());
        }
        told_machine(&mut trust, &peers[0].id, Management::Personal);
        told_machine(&mut trust, &peers[1].id, Management::Managed);
        let mut recipients = Recipients::new(trust, peers.iter().map(|p| p.id).collect());
        recipients.profile = Some("boss".into());
        recipients.workiq_account = true;
        let mut squads = SquadStore::default();
        squads
            .set("devs", vec!["belton-devbox-ai".into(), "devbox2".into()])
            .unwrap();
        squads.set("home", vec!["belton-devbox-ai".into()]).unwrap();
        Members {
            peers,
            squads,
            recipients,
            kb: KnowledgeBase::new(dir.path().join("kb")),
            skills: Skills::new(dir.path().join("skills")),
            _dir: dir,
        }
    }

    impl Members {
        /// The plan check's errors for plan `text`, each after its step's id.
        fn errors(&self, text: &str) -> Vec<String> {
            let plan = Plan::parse(text).unwrap();
            let checked = preflight(
                &plan,
                &self.peers,
                &self.squads,
                &self.kb,
                &self.skills,
                &self.recipients,
            );
            checked
                .into_iter()
                .filter(|p| p.error)
                .map(|p| format!("{}: {}", p.step.unwrap_or_default(), p.message))
                .collect()
        }
    }

    /// The plan check refuses a step pinned to a member whose machine isn't company-managed, in
    /// a folder there that is a work repository's (#2311), here on a GHE.com host, with a
    /// fallback squad or not, saying why and what to do: on a personal machine, and on one whose
    /// hello told nothing of it, with how to say it is managed. Pinned to the managed member it
    /// passes, as does a personal repository's folder, or the data folder, on the personal
    /// member. A squad step passes while one of its members can take it, and is refused once
    /// none can.
    #[test]
    fn plan_check_refuses_work_step_pinned_to_personal_member() {
        let members = members("contoso.ghe.com/acme/app");
        let work = "folder 'app' there is a work repository (it is on GitHub Enterprise, \
                    contoso.ghe.com): work repositories stay on managed machines";
        let refused = format!(
            "build: belton-devbox-ai is a personal machine, and {work}. Pin the step to a \
             member on a managed machine."
        );
        assert_eq!(
            members.errors("build @belton-devbox-ai:app Build it"),
            std::slice::from_ref(&refused)
        );
        assert_eq!(
            members.errors("build @belton-devbox-ai:app or #devs Build it"),
            [refused]
        );
        assert_eq!(
            members.errors("build @devbox4:app Build it"),
            [format!(
                "build: devbox4 is a machine not known to be managed, and {work}. Pin the step \
                 to a member on a managed machine, or, if devbox4's machine is company-managed, \
                 run `proofkin agent device managed` there and start its agent again."
            )]
        );
        for passes in [
            "build @devbox2:app Build it",
            "build @belton-devbox-ai:blog Write a post",
            "note @belton-devbox-ai Write a note",
            "build #devs:app Build it",
        ] {
            assert_eq!(members.errors(passes), Vec::<String>::new(), "{passes}");
        }
        assert_eq!(
            members.errors("build #home:app Build it"),
            [
                "build: no online member of #home that can run it is on a managed machine: \
                 belton-devbox-ai skipped: a personal machine; work repositories stay on managed \
                 machines"
            ]
        );
    }

    /// The plan check refuses a step that carries Microsoft 365 content pinned to a member whose
    /// machine isn't company-managed (#2311), with a fallback squad or not: one given the results
    /// of a `@workiq` step, one with `workiq=`, and a sign-off of such results, each saying why.
    /// Pinned to the managed member it passes, as do the personal member's own work and a squad
    /// step of such content that a managed member can take; a squad of none is refused.
    #[test]
    fn plan_check_refuses_m365_step_pinned_to_personal_member() {
        let members = members("acme/app");
        let refused = |step: &str| {
            format!(
                "{step}: belton-devbox-ai is a personal machine, and the step carries Microsoft \
                 365 content: Microsoft 365 content stays on managed machines. Pin the step to a \
                 member on a managed machine."
            )
        };
        let ask = "ask @workiq What changed in the launch?\n";
        assert_eq!(
            members.errors(&format!("{ask}use after ask @belton-devbox-ai Write it up")),
            [refused("use")]
        );
        assert_eq!(
            members.errors("find @belton-devbox-ai workiq=files Find the budget"),
            [refused("find")]
        );
        assert_eq!(
            members.errors("find @belton-devbox-ai or #devs workiq=files Find the budget"),
            [refused("find")]
        );
        assert_eq!(
            members.errors(&format!(
                "{ask}ok after ask approve @belton-devbox-ai Is it right?"
            )),
            [refused("ok")]
        );
        for passes in [
            format!("{ask}use after ask @devbox2 Write it up"),
            format!("{ask}use after ask #devs Write it up"),
            "note @belton-devbox-ai:app Write a note".to_owned(),
        ] {
            assert_eq!(members.errors(&passes), Vec::<String>::new(), "{passes}");
        }
        assert_eq!(
            members.errors(&format!("{ask}use after ask #home Write it up")),
            [
                "use: no online member of #home that can run it is on a managed machine: \
                 belton-devbox-ai skipped: a personal machine; Microsoft 365 content stays on \
                 managed machines"
            ]
        );
    }

    /// The plan check refuses a step that reads Microsoft 365 through its folder's Work IQ server
    /// (`mcp=workiq`) pinned to a member whose machine isn't company-managed (#2311), as Work IQ
    /// stays on managed machines: on a personal machine, and on one whose hello told nothing of
    /// it. Pinned to the managed member it passes, as does a squad step a managed member can
    /// take; a squad of none is refused.
    #[test]
    fn plan_check_refuses_work_iq_step_pinned_to_personal_member() {
        let mut members = members("acme/app");
        for peer in &mut members.peers {
            peer.shares[0].mcp = vec![crate::workiq::gateway::SERVER.into()];
        }
        let refused = |name: &str, machine: &str, fix: &str| {
            format!(
                "draft: {name} is {machine}, and the step carries Microsoft 365 content: \
                 Microsoft 365 content stays on managed machines. Pin the step to a member on a \
                 managed machine{fix}."
            )
        };
        assert_eq!(
            members.errors("draft @belton-devbox-ai:app mcp=workiq Draft the replies"),
            [refused("belton-devbox-ai", "a personal machine", "")]
        );
        assert_eq!(
            members.errors("draft @devbox4:app mcp=workiq Draft the replies"),
            [refused(
                "devbox4",
                "a machine not known to be managed",
                ", or, if devbox4's machine is company-managed, run `proofkin agent device \
                 managed` there and start its agent again"
            )]
        );
        for passes in [
            "draft @devbox2:app mcp=workiq Draft the replies",
            "draft #devs:app mcp=workiq Draft the replies",
            "draft @belton-devbox-ai:app Draft the replies",
        ] {
            assert_eq!(members.errors(passes), Vec::<String>::new(), "{passes}");
        }
        assert_eq!(
            members.errors("draft #home:app mcp=workiq Draft the replies"),
            [
                "draft: no online member of #home that can run it is on a managed machine: \
                 belton-devbox-ai skipped: a personal machine; Microsoft 365 content stays on \
                 managed machines"
            ]
        );
    }
}
