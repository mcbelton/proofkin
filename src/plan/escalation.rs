//! A fan-in (`apply=a,b`) that ran out of time goes on as one whose check failed does (#3830):
//! the automatic resume that runs it again does so on the plan's code model, not the light one
//! it timed out on ([`Escalations`]). It goes to a member of its squad that offers that model,
//! on another machine where it can (see [`super::routing`]), and the pull request step that opens
//! its branch goes with it; one with `pin=strict` stays on its peer. Where the model isn't
//! offered, or the plan check refuses it there, it runs on its light model again, and says why.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::checking::{fan_in_refusal, offers_step, unable};
use super::conventions::Linked;
use super::fan_in::joins;
use super::managed::{Carries, kept_off, work_given};
use super::pull_requests::PullRequestRoutes;
use super::{
    Plan, Problem, Recipients, SquadStore, Step, StepState, Target, TimedOut, ancestors,
    pr_branch_sources, result_labels, squad_of,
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
    /// step. One that ran on the code model at its effort already isn't among them, and runs as
    /// it did. `check` is the plan check the resume must pass (see [`super::preflight`]).
    pub(crate) fn apply(
        &self,
        plan: &mut Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
        check: impl Fn(&Plan) -> Vec<Problem>,
    ) -> BTreeMap<String, Escalation> {
        let mut found = BTreeMap::new();
        for late in &self.late {
            let decided = self.decide(late, plan, peers, squads, recipients, &check);
            if let Some((escalation, moved)) = decided {
                if escalation.stays.is_none() {
                    *plan = moved;
                }
                found.insert(late.id.clone(), escalation);
            }
        }
        found
    }

    /// How `late` goes on, and `plan` with it on the code model. None when it ran on the code
    /// model, at its effort, already.
    fn decide(
        &self,
        late: &Late,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
        check: &impl Fn(&Plan) -> Vec<Problem>,
    ) -> Option<(Escalation, Plan)> {
        let step = plan.steps.iter().find(|s| s.id == late.id)?;
        let ready = self.prepared.steps.iter().find(|s| s.id == late.id)?;
        let ran_at = (late.peer.as_deref())
            .and_then(|name| peers.iter().find(|peer| peer.name == name))
            .or_else(|| match &step.target {
                Target::Peer(name) => peers.iter().find(|peer| &peer.name == name),
                _ => None,
            });
        let (recorded, recorded_effort) = match &late.ran_on {
            Some(shown) => ran_with(shown),
            None => (None, None),
        };
        let light = ready
            .model
            .clone()
            .or(recorded)
            .or_else(|| default_model(ran_at?, step.provider));
        let mut code = self.code_model(ready, ran_at, peers, squads);
        // The plan's `effort:` is the effort of each step that names none, as it is prepared.
        code.effort = code.effort.or_else(|| self.prepared.effort.clone());
        // With no name for the code model, only the step's own model= can be taken off it.
        if code.model.is_none() && (step.model.is_none() || step.agent.is_some()) {
            return None;
        }
        let same = match (&light, &code.model) {
            (Some(light), Some(code)) => light.eq_ignore_ascii_case(code),
            _ => false,
        };
        let light_effort = ready.effort.clone().or(recorded_effort);
        if same {
            let works_at = |asked: &Option<String>| {
                effort_at(ran_at, step.provider, light.as_deref(), asked.as_deref())
            };
            let unasked = ready.effort.is_none() && code.effort.is_none();
            if unasked || works_at(&light_effort) == works_at(&code.effort) {
                return None;
            }
        }
        let name = |model: Option<String>, effort: &Option<String>| {
            let model = model.unwrap_or_else(|| DEFAULT_MODEL.to_owned());
            match effort {
                _ if !same => model,
                Some(effort) => format!("{model} at effort={effort}"),
                None => format!("{model} at its default effort"),
            }
        };
        let mut escalation = Escalation {
            light: name(light.clone(), &light_effort),
            code: name(code.model.clone(), &code.effort),
            stays: None,
            peer: late.peer.clone(),
            machine: ran_at.and_then(|peer| Some(peer.machine.as_ref()?.id.clone())),
        };
        let mut again = step.clone();
        again.model = code.model;
        again.effort = code.effort;
        let model = escalation.code.clone();
        let mut moved = plan.clone();
        escalation.stays = if let Some(name) = stays_on(step) {
            put(&mut moved, &again);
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
            put(&mut moved, &again);
            // The pull request is opened where the branch is made.
            for pr in ships(plan, step) {
                let mut pr = pr.clone();
                pr.target = again.target.clone();
                put(&mut moved, &pr);
            }
            self.no_member(&moved, &again.id, &squad, &model, peers, squads, recipients)
        };
        if escalation.stays.is_none() {
            let refused = new_error(&check(&moved), || check(plan));
            escalation.stays = refused.map(|error| {
                format!("the plan check refuses it on the code model {model}: {error}")
            });
        }
        Some((escalation, moved))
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
        // Each member works at its own default effort.
        StepModel {
            model: default_model(peer, step.provider),
            effort: None,
        }
    }

    /// Why no member of #`squad` can take step `id` of `moved`, the plan with it on the code
    /// model `model`, if none can. A paused member can: the resume waits for it.
    #[allow(clippy::too_many_arguments)]
    fn no_member(
        &self,
        moved: &Plan,
        id: &str,
        squad: &str,
        model: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
        recipients: &Recipients,
    ) -> Option<String> {
        let moved = self.with_needs(moved);
        let step = moved.steps.iter().find(|s| s.id == id)?;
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
        let own = super::own_peer::kept(&moved, step);
        let earlier = ancestors(&moved, &step.id);
        let carries = Carries {
            own,
            m365: own || step.m365.is_some() || !self.labeled.is_disjoint(&earlier),
            work: work_given(&moved, step, peers, recipients, |_| None),
        };
        let kept_off = kept_off(step, peers, squads, recipients, &carries);
        let routes = PullRequestRoutes::new(&moved, squads);
        let none_sent = BTreeMap::new();
        let able = offering.iter().any(|peer| {
            unable(step, peer).is_none()
                && fan_in_refusal(step, peer).is_none()
                && !kept_off.iter().any(|off| off.name == peer.name)
                && routes.refusal(step, peer, Some(&none_sent)).is_none()
        });
        (!able).then(|| {
            format!("no member of #{squad} that offers the code model {model} can take it now")
        })
    }

    /// `plan` with what its steps need as they are sent: the MCP servers of their agents, and
    /// the Microsoft 365 marks of their knowledge.
    fn with_needs(&self, plan: &Plan) -> Plan {
        let mut plan = plan.clone();
        for step in &mut plan.steps {
            if let Some(ready) = self.prepared.steps.iter().find(|s| s.id == step.id) {
                step.mcp.clone_from(&ready.mcp);
                step.m365.clone_from(&ready.m365);
            }
        }
        plan
    }
}

/// Puts `step` in `plan` in place of the one with its id.
fn put(plan: &mut Plan, step: &Step) {
    if let Some(now) = plan.steps.iter_mut().find(|s| s.id == step.id) {
        now.clone_from(step);
    }
}

/// The first error of `found`, the plan check's problems with a fan-in on the code model, that
/// the plan as it was (`before`) doesn't have.
fn new_error(found: &[Problem], before: impl FnOnce() -> Vec<Problem>) -> Option<String> {
    let mut errors = found.iter().filter(|p| p.error).peekable();
    errors.peek()?;
    let before = before();
    let had = |p: &Problem| {
        before
            .iter()
            .any(|b| b.error && b.step == p.step && b.message == p.message)
    };
    errors.find(|p| !had(p)).map(|p| p.message.clone())
}

/// The pull request steps of `plan` on the peer of fan-in `step` that open the branch it makes:
/// only the peer that makes it has it, so they go where the fan-in goes.
fn ships<'a>(plan: &'a Plan, step: &Step) -> Vec<&'a Step> {
    if !matches!(step.target, Target::Peer(_)) {
        return Vec::new();
    }
    let opens = |pr: &Step| pr_branch_sources(plan, pr).iter().any(|s| s.id == step.id);
    plan.steps
        .iter()
        .filter(|pr| pr.pr && pr.target == step.target && opens(pr))
        .collect()
}

/// The peer fan-in `step` stays on, if it does: the one it is pinned to with `pin=strict`.
fn stays_on(step: &Step) -> Option<&str> {
    let Target::Peer(name) = &step.target else {
        return None;
    };
    (step.pin.strict || step.pin.own || name == "me").then_some(name)
}

/// The model and the effort of `shown`, what a result names as the model that did the work (see
/// [`crate::models::shown_model`]).
fn ran_with(shown: &str) -> (Option<String>, Option<String>) {
    let (model, rest) = match shown.split_once(" (") {
        Some((model, rest)) => (Some(model), rest.trim_end_matches(')')),
        None if shown.ends_with(" reasoning") => (None, shown),
        None => (Some(shown), ""),
    };
    let effort = rest
        .split(", ")
        .find_map(|part| part.strip_suffix(" reasoning"));
    (model.map(str::to_owned), effort.map(str::to_owned))
}

/// The effort a task of `provider` that asks for `asked` (none: the default) works at on `model`
/// at `peer`, as far as it is known.
fn effort_at(
    peer: Option<&PeerInfo>,
    provider: Provider,
    model: Option<&str>,
    asked: Option<&str>,
) -> Option<String> {
    let listed = peer.zip(model).and_then(|(peer, model)| {
        let offers = peer.offers.get(&provider)?;
        offers.iter().find(|m| m.id.eq_ignore_ascii_case(model))
    });
    let own = || {
        let choice = crate::models::choice(&peer?.models, provider);
        choice.pick_effort(None).ok().flatten()
    };
    let effort = asked
        .map(str::to_owned)
        .or_else(own)
        .or_else(|| listed?.default_effort.clone())?;
    match listed {
        Some(model) if !model.efforts.is_empty() => {
            crate::models::fit_effort(&effort, &model.efforts)
        }
        _ => Some(effort.to_ascii_lowercase()),
    }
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
    use crate::knowledge::{KnowledgeBase, with_mark};
    use crate::models::Offered;
    use crate::plan::conventions::{Conventions, RepoConventions};
    use crate::plan::preflight;
    use crate::plan::testing::{machine_with, told_machines, worktree_peers};
    use crate::skills::Skills;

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

    /// The boss a late fan-in goes on at: its squad #devs is w1 and w2.
    struct Boss {
        peers: Vec<PeerInfo>,
        recipients: Recipients,
        kb: KnowledgeBase,
        skills: Skills,
        _dir: tempfile::TempDir,
    }

    impl Boss {
        fn with(peers: &[PeerInfo]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                peers: peers.to_vec(),
                recipients: Recipients::default(),
                kb: KnowledgeBase::new(dir.path().join("kb")),
                skills: Skills::new(dir.path().join("skills")),
                _dir: dir,
            }
        }

        /// How `join` of `plan` goes on, having run out of time on w1 on the model its result
        /// calls `ran_on`, and the plan that then runs.
        fn resumes(
            &self,
            plan: &Plan,
            linked: Linked,
            ran_on: Option<&str>,
        ) -> (Option<Escalation>, Plan) {
            let timed_out = TimedOut {
                timeout: 900,
                ran: Some(900),
                waited: None,
            };
            let mut state = StepState::failed(Some("w1".into()), timed_out.to_string());
            if let StepState::Failed { model, .. } = &mut state {
                *model = ran_on.map(str::to_owned);
            }
            let ended = [(step_of(plan, "join"), &state)];
            let (given, finished) = (BTreeMap::new(), BTreeMap::new());
            let prepared = plan.prepare(&self.kb, &self.skills).unwrap();
            let late = Escalations::of(prepared, ended, &given, &finished, || linked)
                .expect("a fan-in ran out of time");
            let mut squads = SquadStore::default();
            squads.set("devs", vec!["w1".into(), "w2".into()]).unwrap();
            let Self {
                peers,
                recipients,
                kb,
                skills,
                ..
            } = self;
            let mut runs = plan.clone();
            let mut found = late.apply(&mut runs, peers, &squads, recipients, |plan| {
                preflight(plan, peers, &squads, kb, skills, recipients)
            });
            (found.remove("join"), runs)
        }
    }

    fn step_of<'a>(plan: &'a Plan, id: &str) -> &'a Step {
        plan.steps.iter().find(|s| s.id == id).unwrap()
    }

    /// How `join` of `plan` goes on with `peers`, having run out of time on w1, and its step as
    /// it then runs.
    fn goes_on(plan: &Plan, linked: Linked, peers: &[PeerInfo]) -> (Option<Escalation>, Step) {
        let (escalation, runs) = Boss::with(peers).resumes(plan, linked, None);
        (escalation, step_of(&runs, "join").clone())
    }

    /// Plan conventions of the folder app that give code work `models`.
    fn code_work(models: &str) -> Linked {
        Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(&format!("---\nmodels: code {models}\n---\n"))
                    .unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        }
    }

    /// Issue #3830: a fan-in whose light model is the code model is escalated only when that
    /// changes the effort it works at, a default one included, as its peer and its result say.
    #[test]
    fn a_late_fan_in_on_the_code_model_goes_on_only_at_another_effort_than_it_ran_at() {
        let line = |inputs: &str, join: &str, default: Option<&str>, ran_on: Option<&str>| {
            let mut peers = offering(&["big"], &["big"]);
            for peer in &mut peers {
                let choice = peer.models.entry(Provider::Copilot).or_default();
                choice.default = Some("big".into());
                choice.effort = default.map(str::to_owned);
            }
            let plan = plan([inputs; 3], &format!("#devs:app {join}"));
            let (escalation, runs) = Boss::with(&peers).resumes(&plan, Linked::default(), ran_on);
            let effort = step_of(&runs, "join").effort.clone();
            escalation.map(|e| (e.line("join"), effort))
        };
        let (big, low, high) = ("model=big", "model=big effort=low", "model=big effort=high");
        let said = "join ran out of time on big at effort=low; trying again on big at its \
                    default effort";
        assert_eq!(
            line(big, low, Some("high"), None),
            Some((said.to_owned(), None))
        );
        assert_eq!(line(big, low, Some("low"), None), None);
        assert_eq!(line(high, big, Some("high"), None), None);
        assert_eq!(line(high, big, None, Some("big (high reasoning)")), None);
        assert!(line(high, big, None, Some("big (low reasoning)")).is_some());
        assert_eq!(line("", "", Some("high"), None), None);
    }

    /// Issue #3830: the plan's `effort:` is the code model's effort where nothing else gives
    /// one, as the plan is prepared, so a member that doesn't allow it isn't one to move to.
    #[test]
    fn a_late_fan_in_takes_the_plans_effort_when_the_code_model_names_none() {
        let mut plan = plan(["", "", ""], "#devs:app model=light");
        plan.effort = Some("low".into());
        let mut peers = offering(&["light"], &["light", "big"]);
        let (escalation, step) = goes_on(&plan, code_work("big"), &peers);
        assert_eq!(escalation.unwrap().stays, None);
        assert_eq!(step.effort.as_deref(), Some("low"));

        let choice = peers[1].models.entry(Provider::Copilot).or_default();
        choice.efforts = vec!["high".into()];
        let (escalation, step) = goes_on(&plan, code_work("big"), &peers);
        assert_eq!(
            escalation.unwrap().stays.as_deref(),
            Some("no online member of #devs offers the code model big")
        );
        assert_eq!(step.model.as_deref(), Some("light"));
    }

    /// Issue #3830: a member takes the fan-in on the code model only with the MCP servers its
    /// agent file needs.
    #[test]
    fn a_late_fan_in_moves_only_to_a_member_with_its_agents_mcp_servers() {
        let join = format!("#devs:app agent=web {LIGHT}");
        let plan = plan(["model=big"; 3], &join);
        let mut peers = offering(&["light"], &["light", "big"]);
        peers[0].shares[0].mcp = vec!["browser".into()];
        let stays = |peers: &[PeerInfo]| {
            let boss = Boss::with(peers);
            let agent = "---\ndescription: Tests pages\nmcp: [browser]\n---\nTest the page.";
            boss.skills.add_agent("web", agent).unwrap();
            let (escalation, _) = boss.resumes(&plan, Linked::default(), None);
            escalation.unwrap().stays
        };
        assert_eq!(
            stays(&peers).as_deref(),
            Some("no member of #devs that offers the code model big can take it now")
        );
        peers[1].shares[0].mcp = vec!["browser".into()];
        assert_eq!(stays(&peers), None);
    }

    /// Issue #3830: a paused member that alone offers the code model is waited for, as any
    /// resume waits for a paused peer.
    #[test]
    fn a_late_fan_in_waits_for_a_paused_member_that_alone_offers_the_code_model() {
        let mut peers = offering(&["light"], &["light", "big"]);
        peers[1].paused = true;
        let plan = plan(["model=big"; 3], &format!("#devs:app {LIGHT}"));
        let (escalation, step) = goes_on(&plan, Linked::default(), &peers);
        assert_eq!(escalation.unwrap().stays, None);
        assert_eq!(step.model.as_deref(), Some("big"));
    }

    /// Issue #3830: the pull request step that opens a fan-in's branch moves with it, so naming
    /// the same peer doesn't keep the fan-in there; both stay for a fan-in with `pin=strict`.
    #[test]
    fn the_pull_request_step_of_a_late_fan_in_goes_where_the_fan_in_goes() {
        let mut peers = offering(&["light"], &["light", "big"]);
        for peer in &mut peers {
            peer.shares[0].pull_requests = true;
        }
        let goes = |pin: &str| {
            let plan = Plan::parse(&format!(
                "one #devs:app model=big Write one\ntwo #devs:app model=big Write two\n\
                 join after one,two @w1:app{pin} {LIGHT} apply=one,two Join them\n\
                 ship after join pr @w1:app"
            ))
            .unwrap();
            let (escalation, runs) = Boss::with(&peers).resumes(&plan, Linked::default(), None);
            let target = |id| step_of(&runs, id).target.clone();
            (escalation.unwrap().stays, target("join"), target("ship"))
        };
        let devs = Target::Squad("devs".into());
        assert_eq!(goes(""), (None, devs.clone(), devs));
        let w1 = Target::Peer("w1".into());
        let none = "its peer w1 has no code model (it doesn't offer big)";
        assert_eq!(goes(" pin=strict"), (Some(none.into()), w1.clone(), w1));
    }

    /// Issue #3830: a fan-in on Microsoft 365 content stays on its light model where a member
    /// that would get it on the code model has no grant for it: its resume would be refused.
    #[test]
    fn a_late_fan_in_on_microsoft_365_content_stays_where_the_plan_check_refuses_its_move() {
        use crate::device::Management::Managed;
        let join = format!("@w1:app context=hr {LIGHT}");
        let plan = plan(["model=big"; 3], &join);
        let stays = |w1: &[&str], granted: usize| {
            let mut boss = Boss::with(&offering(w1, &["light", "big"]));
            let marked = with_mark("Pay bands", &["HR".into()]);
            boss.kb.write("hr", &marked, "").unwrap();
            let (mut trust, ids) = told_machines(&[("w1", Managed), ("w2", Managed)]);
            for peer in &mut trust.peers[..granted] {
                peer.m365 = Some(crate::trust::M365Grant {
                    labels: vec!["HR".into()],
                    tools: false,
                });
            }
            for (peer, id) in boss.peers.iter_mut().zip(ids) {
                peer.id = id;
            }
            boss.recipients = Recipients::new(trust, Vec::new());
            let (escalation, _) = boss.resumes(&plan, Linked::default(), None);
            escalation.unwrap().stays
        };
        for w1 in [&["light"][..], &["light", "big"]] {
            let refused = stays(w1, 1).unwrap();
            assert!(
                refused.starts_with("the plan check refuses it on the code model big: "),
                "{refused}"
            );
            assert!(refused.contains("w2 may not receive"), "{refused}");
        }
        assert_eq!(stays(&["light"], 2), None);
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
        let (escalation, step) = goes_on(&plan, code_work("big high"), &peers);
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
