//! A fan-in (`apply=a,b`) that ran out of time goes on as one whose check failed does (#3830):
//! the automatic resume that runs it again does so on the plan's code model, not the light one
//! it timed out on ([`Escalations`]). It goes to a member of its squad that offers that model,
//! on another machine where it can (see [`super::routing`]); one with `pin=strict` stays on its
//! peer. Where the model isn't offered, it runs on its light model again, and says why.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::checking::{fan_in_refusal, offers_step, unable};
use super::conventions::Linked;
use super::fan_in::joins;
use super::managed::{Carries, kept_off, work_given};
use super::pull_requests::PullRequestRoutes;
use super::{
    Plan, Recipients, SquadStore, Step, StepState, Target, TimedOut, ancestors, pr_branch_sources,
    result_labels, squad_of,
};
use crate::agent::PeerInfo;
use crate::llm::Provider;

/// What a step's model is called when nothing names it.
const DEFAULT_MODEL: &str = "its agent's default model";

/// How an automatic resume runs a fan-in that ran out of time (#3830), kept with the resume
/// (see [`crate::resume::Automatic::escalated`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    /// The model it ran out of time on, and the plan's code model.
    pub light: String,
    pub code: String,
    /// Why it runs on the light model again, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stays: Option<String>,
    /// The peer it ran out of time on, and that peer's machine: another is preferred now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

impl Escalation {
    /// What the card and the record of step `id` say of it.
    pub fn line(&self, id: &str) -> String {
        let Self { light, code, .. } = self;
        match &self.stays {
            None => format!("{id} ran out of time on {light}; trying again on {code}"),
            Some(why) => format!("{id} ran out of time on {light}; trying again on {light}: {why}"),
        }
    }

    /// Whether `peer` is where the light model's try ran, or on that peer's machine.
    pub(super) fn ran_on(&self, peer: &PeerInfo) -> bool {
        self.peer.as_deref() == Some(peer.name.as_str())
            || (self.machine.is_some() && !super::off_machine(peer, self.machine.as_deref()))
    }
}

/// The model and reasoning effort a resumed step runs with instead of its plan's (none: its
/// agent's default).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// A fan-in that ran out of time: its step's id, the model it ran on if known, and its peer.
#[derive(Debug)]
struct Late {
    id: String,
    ran_on: Option<String>,
    peer: Option<String>,
}

/// The fan-ins of a stopped run that ran out of time, for the automatic resume that runs them
/// again: [`Self::apply`] says how each goes on with the peers connected then.
#[derive(Debug)]
pub(crate) struct Escalations {
    late: Vec<Late>,
    /// The plan with each step's model and effort as its header and agents give them.
    prepared: Plan,
    conventions: Linked,
    /// The reused steps whose results carry Microsoft 365 labels.
    labeled: BTreeSet<String>,
}

impl Escalations {
    /// Those of the steps that `ended` as given in a stopped run of `prepared`, a plan as
    /// [`Plan::prepare`] makes it, but for the ones that ran on a model or effort `given` by a
    /// resume, its owner's or an automatic one that moved them to the code model: they keep it.
    /// `finished` are the results the resume reuses. None when no fan-in ran out of time.
    pub(crate) fn of<'a>(
        prepared: Plan,
        ended: impl IntoIterator<Item = (&'a Step, &'a StepState)>,
        given: &BTreeMap<String, StepModel>,
        finished: &BTreeMap<String, StepState>,
        conventions: impl FnOnce() -> Linked,
    ) -> Option<Self> {
        let late: Vec<Late> = ended
            .into_iter()
            .filter(|(step, _)| joins(step) && !given.contains_key(&step.id))
            .filter_map(|(step, state)| match state {
                StepState::Failed {
                    error, model, peer, ..
                } if TimedOut::of_error(error).is_some() => Some(Late {
                    id: step.id.clone(),
                    ran_on: model.clone(),
                    peer: peer.clone(),
                }),
                _ => None,
            })
            .collect();
        if late.is_empty() {
            return None;
        }
        let labeled = finished
            .iter()
            .filter(|(_, state)| result_labels(state).is_some_and(|labels| !labels.is_empty()))
            .map(|(id, _)| id.clone())
            .collect();
        Some(Self {
            late,
            prepared,
            conventions: conventions(),
            labeled,
        })
    }

    /// Gives each of these fan-ins in `plan`, the plan that runs, the code model and the place
    /// it runs on it, with the connected `peers` as they are now; returns how each goes on, by
    /// step. One whose model is the code model already isn't among them, and runs as it did.
    pub(crate) fn apply(
        &self,
        plan: &mut Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
    ) -> BTreeMap<String, Escalation> {
        let mut found = BTreeMap::new();
        for late in &self.late {
            if let Some((escalation, step)) = self.decide(late, plan, peers, squads, recipients) {
                if let Some(now) = plan.steps.iter_mut().find(|s| s.id == late.id) {
                    *now = step;
                }
                found.insert(late.id.clone(), escalation);
            }
        }
        found
    }

    /// How `late` goes on, and its step as it then runs. None when its light model is the code
    /// model.
    fn decide(
        &self,
        late: &Late,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
    ) -> Option<(Escalation, Step)> {
        let step = plan.steps.iter().find(|s| s.id == late.id)?;
        let ready = self.prepared.steps.iter().find(|s| s.id == late.id)?;
        let ran_at = (late.peer.as_deref())
            .and_then(|name| peers.iter().find(|peer| peer.name == name))
            .or_else(|| match &step.target {
                Target::Peer(name) => peers.iter().find(|peer| &peer.name == name),
                _ => None,
            });
        let light = ready
            .model
            .clone()
            .or_else(|| late.ran_on.clone())
            .or_else(|| default_model(ran_at?, step.provider));
        let code = self.code_model(ready, ran_at, peers, squads);
        // With no name for the code model, only the step's own model= can be taken off it.
        if code.model.is_none() && (step.model.is_none() || step.agent.is_some()) {
            return None;
        }
        let same = match (&light, &code.model) {
            (Some(light), Some(code)) => light.eq_ignore_ascii_case(code),
            _ => false,
        };
        if same && (code.effort.is_none() || code.effort == ready.effort) {
            return None;
        }
        let name = |model: Option<String>, effort: &Option<String>| {
            let model = model.unwrap_or_else(|| DEFAULT_MODEL.to_owned());
            match effort {
                Some(effort) if same => format!("{model} at effort={effort}"),
                _ => model,
            }
        };
        let mut escalation = Escalation {
            light: name(light, &ready.effort),
            code: name(code.model.clone(), &code.effort),
            stays: None,
            peer: late.peer.clone(),
            machine: ran_at.and_then(|peer| Some(peer.machine.as_ref()?.id.clone())),
        };
        let mut again = step.clone();
        again.model = code.model;
        again.effort = code.effort;
        let model = escalation.code.clone();
        escalation.stays = if let Some(name) = stays_on(plan, step) {
            match peers.iter().find(|peer| peer.name == name) {
                Some(peer) if offers_step(peer, &again) => None,
                Some(_) => Some(format!(
                    "its peer {name} has no code model (it doesn't offer {model})"
                )),
                None => Some(format!(
                    "its peer {name} isn't connected, so it has no code model"
                )),
            }
        } else {
            let squad = match &step.target {
                Target::Squad(squad) => squad.clone(),
                _ => match &step.fallback {
                    Some(fallback) => fallback.squad.clone(),
                    None => squad_of(plan, step, self.conventions.squad_of(step, peers, squads)),
                },
            };
            again.target = Target::Squad(squad.clone());
            self.no_member(plan, &again, &squad, &model, peers, squads, recipients)
        };
        let step = match escalation.stays {
            None => again,
            Some(_) => step.clone(),
        };
        Some((escalation, step))
    }

    /// The plan's code model and its effort for fan-in `step`: the model most of the steps it
    /// applies run on (the first applied one's on a tie), at the effort most of those use, else
    /// the one its folder's plan conventions give code work, else the default of the peer it
    /// `ran_at`, or of a member of its squad.
    fn code_model(
        &self,
        step: &Step,
        ran_at: Option<&PeerInfo>,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> StepModel {
        let inputs: Vec<&Step> = step
            .apply
            .iter()
            .filter_map(|id| self.prepared.steps.iter().find(|s| &s.id == id))
            .filter(|input| input.provider == step.provider && input.model.is_some())
            .collect();
        let models = inputs.iter().filter_map(|input| input.model.as_deref());
        if let Some(model) = most(models) {
            let efforts = inputs
                .iter()
                .filter(|input| {
                    (input.model.as_deref()).is_some_and(|m| m.eq_ignore_ascii_case(model))
                })
                .map(|input| input.effort.as_deref().unwrap_or_default());
            return StepModel {
                model: Some(model.to_owned()),
                effort: most(efforts).filter(|e| !e.is_empty()).map(str::to_owned),
            };
        }
        if let Some(given) = self.conventions.code_model(step, peers, squads)
            && given.model.is_some()
        {
            return StepModel {
                model: given.model.clone(),
                effort: given.effort.clone(),
            };
        }
        let member = || match &step.target {
            Target::Squad(squad) => squads.online(squad, peers)?.first().copied(),
            _ => None,
        };
        let Some(peer) = ran_at.or_else(member) else {
            return StepModel::default();
        };
        StepModel {
            model: default_model(peer, step.provider),
            effort: crate::models::choice(&peer.models, step.provider).effort,
        }
    }

    /// Why no member of #`squad` can take `step`, on the code model `model` now, if none can.
    #[allow(clippy::too_many_arguments)]
    fn no_member(
        &self,
        plan: &Plan,
        step: &Step,
        squad: &str,
        model: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
    ) -> Option<String> {
        let offering: Vec<&PeerInfo> = squads
            .online(squad, peers)
            .unwrap_or_default()
            .into_iter()
            .filter(|peer| offers_step(peer, step))
            .collect();
        if offering.is_empty() {
            return Some(format!(
                "no online member of #{squad} offers the code model {model}"
            ));
        }
        let mut moved = plan.clone();
        for other in &mut moved.steps {
            if other.id == step.id {
                *other = step.clone();
            }
        }
        let own = super::own_peer::kept(&moved, step);
        let earlier = ancestors(&moved, &step.id);
        let carries = Carries {
            own,
            m365: own || step.m365.is_some() || !self.labeled.is_disjoint(&earlier),
            work: work_given(&moved, step, peers, recipients, &[]),
        };
        let kept_off = kept_off(step, peers, squads, recipients, &carries);
        let routes = PullRequestRoutes::new(&moved, squads);
        let none_sent = BTreeMap::new();
        let able = offering.iter().any(|peer| {
            peer.pause().is_none()
                && unable(step, peer).is_none()
                && fan_in_refusal(step, peer).is_none()
                && !kept_off.iter().any(|off| off.name == peer.name)
                && routes.refusal(step, peer, Some(&none_sent)).is_none()
        });
        (!able).then(|| {
            format!("no member of #{squad} that offers the code model {model} can take it now")
        })
    }
}

/// The peer fan-in `step` of `plan` stays on, if it does: the one it is pinned to with
/// `pin=strict`, or whose own pull request step opens the branch it makes, which only that peer
/// then has.
fn stays_on<'a>(plan: &Plan, step: &'a Step) -> Option<&'a str> {
    let Target::Peer(name) = &step.target else {
        return None;
    };
    let ships = || {
        plan.steps.iter().any(|pr| {
            pr.pr
                && pr.target == step.target
                && pr_branch_sources(plan, pr).iter().any(|s| s.id == step.id)
        })
    };
    (step.pin.strict || step.pin.own || name == "me" || ships()).then_some(name)
}

/// The model tasks of `provider` that name none run on at `peer`, if its agent says.
fn default_model(peer: &PeerInfo, provider: Provider) -> Option<String> {
    crate::models::choice(&peer.models, provider)
        .pick(None)
        .ok()
        .flatten()
}

/// The name most of `names` are, case aside: the one that comes first on a tie.
fn most<'a>(names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for name in names {
        match counts
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            Some((_, count)) => *count += 1,
            None => counts.push((name, 1)),
        }
    }
    let top = counts.iter().map(|(_, count)| *count).max()?;
    counts
        .into_iter()
        .find(|(_, count)| *count == top)
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Offered;
    use crate::plan::conventions::{Conventions, RepoConventions};
    use crate::plan::testing::{machine_with, worktree_peers};

    const LIGHT: &str = "model=light effort=low";

    /// Peers w1 and w2, each on a machine of its own and offering the Copilot models given.
    fn offering(w1: &[&str], w2: &[&str]) -> Vec<PeerInfo> {
        let mut peers = worktree_peers(&["w1", "w2"]);
        for (peer, models) in peers.iter_mut().zip([w1, w2]) {
            let listed = models.iter().map(|id| Offered {
                id: (*id).into(),
                ..Default::default()
            });
            peer.offers.insert(Provider::Copilot, listed.collect());
            peer.machine = Some(machine_with(&peer.name, (12, 16), (400, 500), 10));
        }
        peers
    }

    /// The plan whose fan-in `join` runs where and as `join` says, on the work of three steps
    /// with the options `inputs`.
    fn plan(inputs: [&str; 3], join: &str) -> Plan {
        let [one, two, three] = inputs;
        Plan::parse(&format!(
            "one #devs:app {one} Write one\ntwo #devs:app {two} Write two\n\
             three #devs:app {three} Write three\n\
             join after one,two,three {join} apply=one,two,three Join them"
        ))
        .unwrap()
    }

    /// How `join` of `plan` goes on with `peers`, having run out of time on w1, and its step as
    /// it then runs.
    fn goes_on(plan: &Plan, linked: Linked, peers: &[PeerInfo]) -> (Option<Escalation>, Step) {
        let timed_out = TimedOut {
            timeout: 900,
            ran: Some(900),
            waited: None,
        };
        let state = StepState::failed(Some("w1".into()), timed_out.to_string());
        let ended = [(plan.steps.last().unwrap(), &state)];
        let (given, finished) = (BTreeMap::new(), BTreeMap::new());
        let late = Escalations::of(plan.clone(), ended, &given, &finished, || linked)
            .expect("a fan-in ran out of time");
        let mut squads = SquadStore::default();
        squads.set("devs", vec!["w1".into(), "w2".into()]).unwrap();
        let mut runs = plan.clone();
        let mut found = late.apply(&mut runs, peers, &squads, &Recipients::default());
        (found.remove("join"), runs.steps.pop().unwrap())
    }

    /// Issue #3830: the code model is the one most of the steps a fan-in applies use, at their
    /// effort, not the first one's; on a tie it is the first one's.
    #[test]
    fn a_late_fan_in_runs_on_the_model_most_of_its_inputs_use_and_the_first_ones_on_a_tie() {
        let all = ["light", "big", "huge"];
        let peers = offering(&all, &all);
        let code = |inputs| {
            let plan = plan(inputs, &format!("#devs:app {LIGHT}"));
            let (escalation, step) = goes_on(&plan, Linked::default(), &peers);
            assert_eq!(escalation.unwrap().stays, None);
            (step.model.unwrap(), step.effort.unwrap())
        };
        let (huge, big) = ("model=huge effort=max", "model=big effort=high");
        assert_eq!(code([huge, big, big]), ("big".into(), "high".into()));
        assert_eq!(code([huge, big, ""]), ("huge".into(), "max".into()));
    }

    /// Issue #3830: when no step a fan-in applies names a model, the code model is the one its
    /// folder's plan conventions give code work, else its agent's default.
    #[test]
    fn with_no_input_naming_a_model_the_conventions_code_model_is_used_else_the_agents_default() {
        let all = ["light", "big", "usual"];
        let mut peers = offering(&all, &all);
        for peer in &mut peers {
            let choice = peer.models.entry(Provider::Copilot).or_default();
            choice.default = Some("usual".into());
        }
        let plan = plan(["", "", ""], &format!("#devs:app {LIGHT}"));
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse("---\nmodels: code big high\n---\n").unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let (escalation, step) = goes_on(&plan, linked, &peers);
        assert_eq!(
            escalation.unwrap().line("join"),
            "join ran out of time on light; trying again on big"
        );
        assert_eq!(step.model.as_deref(), Some("big"));
        assert_eq!(step.effort.as_deref(), Some("high"));

        let (escalation, step) = goes_on(&plan, Linked::default(), &peers);
        assert_eq!(
            escalation.unwrap().line("join"),
            "join ran out of time on light; trying again on usual"
        );
        assert_eq!(step.model.as_deref(), Some("usual"));
    }

    /// Issue #3830: a fan-in not pinned with `pin=strict` goes to its plan's squad, though it
    /// named the peer it timed out on; where no member offers the code model it stays as it
    /// was, saying why. One on the code model already isn't escalated.
    #[test]
    fn a_late_fan_in_moves_to_its_squad_unless_no_member_offers_the_code_model() {
        let inputs = ["model=big effort=high"; 3];
        let named = plan(inputs, &format!("@w1:app {LIGHT}"));
        let peers = offering(&["light"], &["light", "big"]);
        let (escalation, step) = goes_on(&named, Linked::default(), &peers);
        let escalation = escalation.unwrap();
        assert_eq!(escalation.stays, None);
        assert_eq!(step.target, Target::Squad("devs".into()));
        assert_eq!(step.model.as_deref(), Some("big"));
        assert!(escalation.ran_on(&peers[0]) && !escalation.ran_on(&peers[1]));
        let mut beside = peers[1].clone();
        beside.machine = peers[0].machine.clone();
        assert!(escalation.ran_on(&beside), "on the light try's machine");

        let peers = offering(&["light"], &["light"]);
        let (escalation, step) = goes_on(&named, Linked::default(), &peers);
        assert_eq!(
            escalation.unwrap().line("join"),
            "join ran out of time on light; trying again on light: no online member of #devs \
             offers the code model big"
        );
        assert_eq!(&step, named.steps.last().unwrap());

        let already = plan(inputs, "#devs:app model=big effort=high");
        let peers = offering(&["big"], &["big"]);
        let (escalation, step) = goes_on(&already, Linked::default(), &peers);
        assert_eq!(escalation, None);
        assert_eq!(&step, already.steps.last().unwrap());
    }

    /// Issue #3830: a fan-in with `pin=strict` never leaves its peer: it runs there on the code
    /// model where the peer offers it, else on its light model, though another member of its
    /// squad offers the code model, saying that its peer has none.
    #[test]
    fn a_strictly_pinned_late_fan_in_stays_on_its_peer_with_or_without_the_code_model() {
        let inputs = ["model=big effort=high"; 3];
        let plan = plan(inputs, &format!("@w1:app pin=strict {LIGHT}"));
        let on_w1 = Target::Peer("w1".into());

        let peers = offering(&["light", "big"], &["light", "big"]);
        let (escalation, step) = goes_on(&plan, Linked::default(), &peers);
        assert_eq!(
            escalation.unwrap().line("join"),
            "join ran out of time on light; trying again on big"
        );
        assert_eq!(step.target, on_w1);
        assert_eq!(step.model.as_deref(), Some("big"));
        assert_eq!(step.effort.as_deref(), Some("high"));

        let peers = offering(&["light"], &["light", "big"]);
        let (escalation, step) = goes_on(&plan, Linked::default(), &peers);
        assert_eq!(
            escalation.unwrap().line("join"),
            "join ran out of time on light; trying again on light: its peer w1 has no code \
             model (it doesn't offer big)"
        );
        assert_eq!(step.target, on_w1);
        assert_eq!(step.model.as_deref(), Some("light"));
    }
}
