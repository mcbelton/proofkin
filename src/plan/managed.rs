//! Work stays on company-managed machines (#2311, see [`crate::work_guard`]): a step in a work
//! repository's folder, one given the results of such a step (directly or through others, see
//! [`work_before`]) or the text of a work repository's issue (see [`work_issue`]; in a run that
//! isn't tracked, or that works on such an issue itself, any of its steps, see
//! [`issue_in_words`]), or one that
//! carries Microsoft 365 content (a `workiq=` step, one given
//! the results of a `@workiq` step, or work holding Microsoft 365 labels), never goes to a member
//! whose machine is personal or not known to be managed, by what its hello last told (see
//! [`crate::trust::TrustStore::management_by_id`]); nor does a sign-off that shows such results.
//! A squad step skips such members, and its card says why; one pinned to such a member fails,
//! saying why, as the plan check refuses it (see [`super::preflight`]). Personal and open-source
//! work goes to any member, as before.

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;

use super::own_peer::NOT_OWN;
use super::placement::{Choice, PausedSquad, pause_wait, waits_for_member};
use super::{IssueText, Plan, Recipients, SquadStore, Step, Target, Track, ancestors};
use crate::agent::PeerInfo;
use crate::device::Management;
use crate::repo_account::RepoRef;
use crate::work_guard::{M365_STAYS, WORK_REPOS_STAY, WorkReason, not_managed};

/// What a step carries that stays on company-managed machines, beside its own folder (#2311).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Carries {
    /// The task or results of a step for the owner's own peers (`pin=own`, #3053): only those
    /// get it (see [`super::own_peer::kept`]).
    pub own: bool,
    /// Microsoft 365 content.
    pub m365: bool,
    /// What it is given of a work repository, in words (see [`work_given`]).
    pub work: Option<String>,
}

/// What `step` is given of a work repository beside its own folder, if anything, in words: the
/// results of a step in one's folder (see [`work_before`]), else the text of one's issue, else
/// the results of a step given such a text, which may tell it (#4430): "the results of step
/// 'fix', which gets the text of issue acme/app#12, a work repository's (…)". `issue` says, by
/// step, which text its task gets (see [`work_issue`]).
pub(super) fn work_given(
    plan: &Plan,
    step: &Step,
    peers: &[PeerInfo],
    recipients: &Recipients,
    issue: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let before = || {
        let earlier = ancestors(plan, &step.id);
        let mut earlier = plan.steps.iter().filter(|s| earlier.contains(&s.id));
        earlier.find_map(|before| {
            let text = issue(&before.id)?;
            Some(format!(
                "the results of step '{}', which gets {text}",
                before.id
            ))
        })
    };
    work_before(plan, step, peers, recipients)
        .or_else(|| issue(&step.id))
        .or_else(before)
}

/// The issue of a work repository among `issues` (the text of the plan's issues a step gets,
/// see [`super::RunContext::issue_texts`]), if any, in words (#2460): its title, body and
/// comments stay on managed machines, as `recipients` tell. "the text of issue acme/app#12, a
/// work repository's (it is on GitHub Enterprise, contoso.ghe.com)".
pub(super) fn work_issue(issues: &[IssueText], recipients: &Recipients) -> Option<String> {
    issues.iter().find_map(|issue| {
        let (slug, number) = issue.issue.rsplit_once('#')?;
        let repo = RepoRef {
            host: issue.host.clone(),
            slug: slug.to_owned(),
        };
        work_issue_in(&repo, number.parse().ok()?, recipients)
    })
}

/// Issue `number` of `repo` as [`work_issue`] words it, if `repo` is a work repository, as
/// `recipients` tell.
pub(super) fn work_issue_in(
    repo: &RepoRef,
    number: u64,
    recipients: &Recipients,
) -> Option<String> {
    let reason = work_issue_named(repo, number, recipients)?;
    Some(format!("the text of {reason}"))
}

/// Issue `number` of `repo`, if `repo` is a work repository, and why it is one, as `recipients`
/// tell: "issue acme/app#12, a work repository's (…)".
fn work_issue_named(repo: &RepoRef, number: u64, recipients: &Recipients) -> Option<String> {
    let reason = recipients.work.reason(&repo.host, &repo.slug)?;
    Some(format!(
        "issue {}#{number}, a work repository's ({reason})",
        repo.slug
    ))
}

/// What every step of `plan` may be given of a work repository's issue, in words (#4430): the one
/// its run works on (`track:`), or one a step names (`issue=`) when the run isn't tracked. No
/// step gets that issue's text, so the plan's own words tell what they need of it (see
/// [`crate::plan_draft`]), and nothing says which of them do. "words that may tell of issue
/// acme/app#12, a work repository's (…)". None for the issues a tracked run's steps name, which
/// tell its steps apart (see [`work_issue`]), and without the owner's profile.
pub(super) fn issue_in_words(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Option<String> {
    let owner = recipients.owner.as_ref().filter(|_| plan.names_issues())?;
    let repos = crate::tracker::work_repositories(owner, plan, peers, squads);
    // A plan with `track: off` may still name a tracker, which tracks nothing then.
    let tracker = match plan.track {
        Some(Track::Off) => None,
        _ => crate::tracker::run_tracker(owner, plan, &repos).ok()?,
    };
    let named = match tracker {
        Some(tracker) => work_issue_named(&tracker, plan.run_issue()?.number(), recipients)?,
        None => crate::tracker::issues_of_plan(owner, plan, peers, squads)
            .iter()
            .find_map(|issue| work_issue_named(&issue.repo, issue.number, recipients))?,
    };
    Some(format!("words that may tell of {named}"))
}

/// The step in a work repository's folder whose results `step` is given, if any, in words
/// (#2311): one it waits for, directly or through others, whose folder is a work repository's
/// on a member among `peers` that shares it, as `recipients` tell. "the results of step 'build'
/// in folder 'app', a work repository's (it is on GitHub Enterprise, contoso.ghe.com)".
pub(super) fn work_before(
    plan: &Plan,
    step: &Step,
    peers: &[PeerInfo],
    recipients: &Recipients,
) -> Option<String> {
    let earlier = ancestors(plan, &step.id);
    plan.steps
        .iter()
        .filter(|before| earlier.contains(&before.id))
        .find_map(|before| {
            let folder = before.share.as_deref()?;
            let reason = peers
                .iter()
                .find_map(|peer| work_folder(peer, folder, recipients))?;
            Some(format!(
                "the results of step '{}' in folder '{folder}', a work repository's ({reason})",
                before.id
            ))
        })
}

/// Why `peer`'s folder `folder` is a work repository's, if it is, as `recipients` tell.
fn work_folder(peer: &PeerInfo, folder: &str, recipients: &Recipients) -> Option<WorkReason> {
    let (host, slug) = peer
        .shares
        .iter()
        .find(|s| s.name == folder)?
        .repo_parts()?;
    recipients.work.reason(host, slug)
}

/// Why the peer `id` doesn't get what stays on the owner's own peers (`carries.own`), if it
/// doesn't: it isn't one, as `recipients` tell.
pub(super) fn not_own(
    id: &EndpointId,
    recipients: &Recipients,
    carries: &Carries,
) -> Option<String> {
    (carries.own && !recipients.trust.owns(&recipients.own, id)).then(|| NOT_OWN.to_owned())
}

/// Why `step` doesn't go to `peer`, if it doesn't: it goes only to the owner's own peers, and
/// `peer` isn't one (see [`not_own`]); or `peer`'s machine isn't company-managed, and
/// the step carries Microsoft 365 content or what it is given of a work repository (`carries`),
/// or its own folder there is a work repository's, as `recipients` tell.
/// "a personal machine; work repositories stay on managed machines".
pub(super) fn refusal(
    step: &Step,
    peer: &PeerInfo,
    recipients: &Recipients,
    carries: &Carries,
) -> Option<String> {
    if let Some(why) = not_own(&peer.id, recipients, carries) {
        return Some(why);
    }
    let machine = not_managed(recipients.trust.management_by_id(&peer.id))?;
    if carries.m365 {
        return Some(format!("{machine}; {M365_STAYS}"));
    }
    let own = || work_folder(peer, step.share.as_deref()?, recipients);
    if carries.work.is_none() && own().is_none() {
        return None;
    }
    Some(format!("{machine}; {WORK_REPOS_STAY}"))
}

/// Why the plan check refuses `step` pinned to `peer` (#2311), if it does: `peer`'s machine isn't
/// company-managed, and the step carries Microsoft 365 content, its folder there is a work
/// repository's, or it is given the results of a step in one (`carries`), as `recipients` tell.
/// Says which, why the repository is a work one, and what to do.
pub(super) fn pinned_refusal(
    step: &Step,
    peer: &PeerInfo,
    recipients: &Recipients,
    carries: &Carries,
) -> Option<String> {
    let management = recipients.trust.management_by_id(&peer.id);
    let machine = not_managed(management)?;
    let own = step
        .share
        .as_deref()
        .and_then(|folder| Some((folder, work_folder(peer, folder, recipients)?)));
    let what = match (carries.m365, own, &carries.work) {
        (true, ..) => format!("the step carries Microsoft 365 content: {M365_STAYS}"),
        (false, Some((folder, reason)), _) => {
            format!("folder '{folder}' there is a work repository ({reason}): {WORK_REPOS_STAY}")
        }
        (false, None, Some(work)) => {
            format!("the step is given {work}: {WORK_REPOS_STAY}")
        }
        (false, None, None) => return None,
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

/// Why `step` wouldn't go to the allowlisted member `id`, which isn't connected, if it wouldn't
/// (#886): its machine isn't company-managed, as its last hello told, and the step carries
/// Microsoft 365 content or the results of a step in a work repository's folder (`carries`), or
/// its folder is a work repository's on a connected member among `peers` that shares it, as
/// `recipients` tell; or the step goes only to the owner's own peers, and it isn't one. Its Dev
/// Box isn't woken for such work.
pub(super) fn offline_refusal(
    step: &Step,
    id: &EndpointId,
    peers: &[PeerInfo],
    recipients: &Recipients,
    carries: &Carries,
) -> Option<String> {
    if let Some(why) = not_own(id, recipients, carries) {
        return Some(why);
    }
    let machine = not_managed(recipients.trust.management_by_id(id))?;
    if carries.m365 {
        return Some(format!("{machine}; {M365_STAYS}"));
    }
    let work = carries.work.is_some()
        || step.share.as_deref().is_some_and(|folder| {
            peers
                .iter()
                .any(|peer| work_folder(peer, folder, recipients).is_some())
        });
    work.then(|| format!("{machine}; {WORK_REPOS_STAY}"))
}

/// The connected peers among `peers` that `step` would go to but doesn't, by [`refusal`] for
/// what it carries (`carries`): the peer it is pinned to, or the online members of its squad.
pub(super) fn kept_off(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
    carries: &Carries,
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
                why: refusal(step, peer, recipients, carries)?,
            })
        })
        .collect()
}

/// Why a sign-off fails when its approver is `name` (`id`) (#2311), if it does: what it shows
/// carries Microsoft 365 content or what it is given of a work repository (`carries`), and
/// `name`'s machine isn't company-managed, as `recipients` tell. "belton-devbox-ai
/// is a personal machine; work repositories stay on managed machines". Nor does one that shows
/// what stays on the owner's own peers go to another's.
pub(super) fn sign_off_refusal(
    name: &str,
    id: &EndpointId,
    recipients: &Recipients,
    carries: &Carries,
) -> Option<String> {
    if let Some(why) = not_own(id, recipients, carries) {
        return Some(format!("{name} is {why}"));
    }
    let machine = not_managed(recipients.trust.management_by_id(id))?;
    let stays = match carries {
        Carries { m365: true, .. } => M365_STAYS,
        Carries { work: Some(_), .. } => WORK_REPOS_STAY,
        _ => return None,
    };
    Some(format!("{name} is {machine}; {stays}"))
}

/// Why the boss asks the member `id` neither to review nor to approve a pull request of
/// repository `slug` on `host` (#2311), if it doesn't: it is a work repository, as `work`
/// tells, and the member's machine isn't company-managed, as `trust` tells. "a personal machine;
/// work repositories stay on managed machines".
pub(super) fn reviewer_refusal(
    work: &crate::work_guard::WorkAccounts,
    trust: &crate::trust::TrustStore,
    host: &str,
    slug: &str,
    id: &EndpointId,
) -> Option<String> {
    let machine = not_managed(trust.management_by_id(id))?;
    work.reason(host, slug)?;
    Some(format!("{machine}; {WORK_REPOS_STAY}"))
}

/// Why a task sent by hand in folder `share` (none: the data folder) doesn't go to `peer`
/// (#2311), if it doesn't: its folder there is a work repository's, by `agent`'s work accounts
/// too, and `peer`'s machine isn't company-managed, as its hello last told `agent`. Says why,
/// and what to do. A task nothing places (one sent to a named peer, the first that serves its
/// provider, or another agent's delegation) is held to it as a squad's member is.
pub fn hand_refusal(
    agent: &crate::agent::Agent,
    share: Option<&str>,
    peer: &PeerInfo,
) -> Option<String> {
    let folder = share?;
    let management = agent.trusted().management_by_id(&peer.id);
    let machine = not_managed(management)?;
    let (host, slug) = peer
        .shares
        .iter()
        .find(|s| s.name == folder)?
        .repo_parts()?;
    let reason = agent.work_accounts().reason(host, slug)?;
    let name = &peer.name;
    let fix = match management {
        Management::Unknown => format!(
            ", or, if {name}'s machine is company-managed, run `proofkin agent device managed` \
             there and start its agent again"
        ),
        _ => String::new(),
    };
    Some(format!(
        "{name} is {machine}, and folder '{folder}' there is a work repository ({reason}): \
         {WORK_REPOS_STAY}. Send it to a member on a managed machine{fix}."
    ))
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
        let member = match kept_off.iter().any(|off| off.why == NOT_OWN) {
            true => "one of your own peers in",
            false => "a member of",
        };
        return Err(PausedSquad(format!(
            "waiting for {member} #{squad} on a managed machine: {skipped}"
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

    /// The plan check refuses a step pinned to a member whose machine isn't company-managed when
    /// it is given the results of a step in a work repository's folder (#2311), whatever its own
    /// folder: a sign-off of them and a later step, each saying which step and why; and a later
    /// squad step once none of its online members that can run it is on a managed machine.
    /// Pinned to the managed member they pass, as does a squad step a managed member can take,
    /// and the same steps after a personal repository's step.
    #[test]
    fn plan_check_refuses_work_results_pinned_to_personal_member() {
        let members = members("contoso.ghe.com/acme/app");
        let refused = |step: &str| {
            format!(
                "{step}: belton-devbox-ai is a personal machine, and the step is given the results \
                 of step 'build' in folder 'app', a work repository's (it is on GitHub Enterprise, \
                 contoso.ghe.com): work repositories stay on managed machines. Pin the step to a \
                 member on a managed machine."
            )
        };
        let build = "build #devs:app Build it\n";
        for (later, step) in [
            (
                "ok after build approve @belton-devbox-ai Is it right?",
                "ok",
            ),
            ("notes after build @belton-devbox-ai Summarize it", "notes"),
            (
                "post after build @belton-devbox-ai:blog Write a post on it",
                "post",
            ),
        ] {
            assert_eq!(members.errors(&format!("{build}{later}")), [refused(step)]);
        }
        assert_eq!(
            members.errors(&format!("{build}notes after build #home Summarize it")),
            [
                "notes: no online member of #home that can run it is on a managed machine: \
                 belton-devbox-ai skipped: a personal machine; work repositories stay on managed \
                 machines"
            ]
        );
        for later in [
            "ok after build approve @devbox2 Is it right?",
            "notes after build @devbox2 Summarize it",
            "notes after build #devs Summarize it",
        ] {
            let passes = format!("{build}{later}");
            assert_eq!(members.errors(&passes), Vec::<String>::new(), "{passes}");
        }
        let personal = "build #devs:blog Write it\n";
        for later in [
            "ok after build approve @belton-devbox-ai Is it right?",
            "notes after build #home Summarize it",
        ] {
            let passes = format!("{personal}{later}");
            assert_eq!(members.errors(&passes), Vec::<String>::new(), "{passes}");
        }
    }

    /// Issue #4430: the plan check says before the run starts that a step can't have the text of a
    /// work repository's issue on the member it is pinned to: the issue it works on or its words
    /// name, as the plan's project says which host it is on, and the results of a step given one.
    /// github.com's issue of the same name and number goes to any member.
    #[test]
    fn plan_check_refuses_a_work_issues_text_pinned_to_personal_member() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        let mut members = members("acme/app");
        members.recipients.owner = Some(profile.clone().into());
        let project = |repo: &str| crate::project::tests::save_shop(&profile, &[repo], None);
        let text = "the text of issue acme/app#497, a work repository's (it is on GitHub \
                    Enterprise, corp.ghe.com)";
        let refused = |step: &str, given: &str| {
            format!(
                "{step}: belton-devbox-ai is a personal machine, and the step is given {given}: \
                 work repositories stay on managed machines. Pin the step to a member on a managed \
                 machine."
            )
        };
        let results = format!("the results of step 'fix', which gets {text}");
        let fix = "project: shop\nfix @devbox2:app issue=#497 Fix it\n";

        project("corp.ghe.com/acme/app");
        for form in ["#497", "acme/app#497", "corp.ghe.com/acme/app#497"] {
            let plan = format!("project: shop\nfix @belton-devbox-ai:app issue={form} Fix it");
            assert_eq!(members.errors(&plan), [refused("fix", text)], "{form}");
        }
        for (later, step, given) in [
            ("look @belton-devbox-ai Look at #497", "look", text),
            (
                "notes after fix @belton-devbox-ai Sum up",
                "notes",
                &results,
            ),
            (
                "ok after fix approve @belton-devbox-ai Is it right?",
                "ok",
                &results,
            ),
        ] {
            let plan = format!("{fix}{later}");
            assert_eq!(members.errors(&plan), [refused(step, given)], "{later}");
        }
        assert_eq!(
            members.errors("project: shop\nfix #home:app issue=#497 Fix it"),
            [
                "fix: no online member of #home that can run it is on a managed machine: \
                 belton-devbox-ai skipped: a personal machine; work repositories stay on managed \
                 machines"
            ]
        );
        // A managed member gets it.
        let managed = format!("{fix}notes after fix #devs Sum up");
        assert_eq!(members.errors(&managed), Vec::<String>::new());

        // An untracked run reads no issue, so what its steps need of it is in their words: none
        // of them goes to a personal machine, one that doesn't name the issue neither.
        let words = "words that may tell of issue acme/app#497, a work repository's (it is on \
                     GitHub Enterprise, corp.ghe.com)";
        let untracked = "project: shop\ntrack: off\nfix @devbox2:app issue=#497 Fix it\n";
        for (steps, step) in [
            (
                "project: shop\ntrack: off\nfix @belton-devbox-ai:app issue=#497 Fix it".into(),
                "fix",
            ),
            (
                format!("{untracked}post @belton-devbox-ai:blog Write that the keys rotate"),
                "post",
            ),
            (
                format!("{untracked}ok approve @belton-devbox-ai Do the keys rotate?"),
                "ok",
            ),
        ] {
            assert_eq!(members.errors(&steps), [refused(step, words)], "{steps}");
        }
        let managed = format!("{untracked}post #devs:blog Write that the keys rotate");
        assert_eq!(members.errors(&managed), Vec::<String>::new());
        // Nor does one that names a tracker beside `track: off`: nothing is tracked there.
        let named = "track: off\ntracker: corp.ghe.com/acme/app\n";
        for (steps, step) in [
            (
                "fix @devbox2:app issue=#497 Fix it\n\
                 post @belton-devbox-ai:blog Write that the keys rotate",
                "post",
            ),
            ("fix @belton-devbox-ai:app issue=#497 Fix it", "fix"),
        ] {
            let errors = members.errors(&format!("{named}{steps}"));
            assert_eq!(errors, [refused(step, words)], "{steps}");
        }

        project("github.com/acme/app");
        for track in ["", "track: off\n"] {
            let public =
                format!("project: shop\n{track}fix @belton-devbox-ai:app issue=#497 Fix it");
            assert_eq!(members.errors(&public), Vec::<String>::new(), "{public}");
        }
    }

    /// Issue #4430: a plan that splits a work repository's issue (`track:`) tells it in its
    /// steps' own words, which name no issue, so the plan check lets none of them go to a
    /// personal machine. A run on github.com's issue of the same name and number, or on a new
    /// issue, goes to any member.
    #[test]
    fn plan_check_refuses_a_step_of_a_split_work_issue_pinned_to_personal_member() {
        let dir = tempfile::tempdir().unwrap();
        let mut members = members("acme/app");
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        members.recipients.owner = Some(profile.into());
        let words = "the step is given words that may tell of issue acme/app#497, a work \
                     repository's (it is on GitHub Enterprise, corp.ghe.com)";
        for header in [
            "track: corp.ghe.com/acme/app#497",
            "tracker: corp.ghe.com/acme/app\ntrack: #497",
        ] {
            for step in [
                "post @belton-devbox-ai Write that the keys rotate",
                "post approve @belton-devbox-ai Do the keys rotate?",
            ] {
                let errors = members.errors(&format!("{header}\n{step}"));
                assert_eq!(errors.len(), 1, "{header}, {step}: {errors:?}");
                assert!(errors[0].contains(words), "{}", errors[0]);
            }
            let managed = format!("{header}\npost #devs:blog Write that the keys rotate");
            assert_eq!(members.errors(&managed), Vec::<String>::new());
        }
        for header in ["track: acme/app#497", "track: The keys rotate"] {
            let public = format!("{header}\npost @belton-devbox-ai Write that the pages load");
            assert_eq!(members.errors(&public), Vec::<String>::new(), "{header}");
        }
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
