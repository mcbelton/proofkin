//! What a plan's model steps run on and cost, as the plan check shows it before the plan
//! starts (#2269): each step's model and reasoning effort as they resolve (its own, its
//! plan's, its agent's model, else the default of the members it may go to), and the premium
//! requests a session on its model costs, as those members' Copilot accounts list it, then
//! the plan's total. Pull request steps' review and CI-fix rounds aren't counted.

use serde::Serialize;

use super::checking::{allowing, unable};
use super::parsing::with_agent;
use super::{Plan, SquadStore, Step, Target};
use crate::agent::PeerInfo;
use crate::evidence::MAX_ATTEMPTS;
use crate::llm::Provider;
use crate::models::policy::Menu;
use crate::skills::Skills;

/// A model step's model, reasoning effort and premium requests before it runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepEstimate {
    pub step: String,
    pub provider: Provider,
    /// The model it runs on: its own (`model=`), its plan's (`model:`) or its agent's, else
    /// the default of the members it may go to where they agree; none: not known here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its reasoning effort: its own (`effort=`) or its plan's (`effort:`), else its members'
    /// default where they agree; none: its model's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The premium requests one session on its model costs, Copilot's multiplier as its
    /// members' accounts list it: none where that isn't known, or its provider bills its own
    /// price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premium_requests: Option<f64>,
    /// The sessions it may run, one an attempt (`attempts=`).
    pub attempts: u32,
    /// All of it, in words.
    pub text: String,
}

/// A plan's model steps and their premium requests in all.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Estimate {
    pub steps: Vec<StepEstimate>,
    /// The premium requests of the steps whose cost is known, one session each.
    pub premium_requests: f64,
    /// Theirs with every attempt the steps may make.
    pub most_premium_requests: f64,
    /// The plan's total, in words; empty for a plan with no model step.
    pub text: String,
}

/// What `plan`'s model steps run on and cost, with `peers` connected, `squads` and the agents
/// of `skills`.
pub fn estimate(plan: &Plan, peers: &[PeerInfo], squads: &SquadStore, skills: &Skills) -> Estimate {
    let mut estimate = Estimate::default();
    for own in plan.steps.iter().filter(|s| s.runs_model()) {
        // An agent that doesn't exist is the check's error: its plan's choices still hold.
        let step = with_agent(own, plan, skills).unwrap_or_else(|_| {
            let mut step = own.clone();
            plan.apply_model_defaults(&mut step);
            step
        });
        let on = members(&step, peers, squads);
        estimate.steps.push(step_estimate(&step, &on));
    }
    if estimate.steps.is_empty() {
        return estimate;
    }
    let known = estimate.steps.iter().filter_map(|s| {
        let one = s.premium_requests?;
        Some((one, one * f64::from(s.attempts)))
    });
    let (one, most) = known.fold((0.0, 0.0), |(a, b), (one, most)| (a + one, b + most));
    estimate.premium_requests = rounded(one);
    estimate.most_premium_requests = rounded(most);
    let uncounted: Vec<String> = estimate
        .steps
        .iter()
        .filter(|s| s.premium_requests.is_none())
        .map(|s| s.step.clone())
        .collect();
    if uncounted.len() == estimate.steps.len() {
        estimate.text = "In all: premium requests not known".to_owned();
        return estimate;
    }
    let total = requests(estimate.premium_requests);
    let mut text = if number(estimate.premium_requests) == "0" {
        format!("In all: {total}")
    } else if estimate.most_premium_requests > estimate.premium_requests {
        let most = number(estimate.most_premium_requests);
        format!("In all: about {total}, up to {most} with every attempt")
    } else {
        format!("In all: about {total}")
    };
    if !uncounted.is_empty() {
        let steps = if uncounted.len() == 1 {
            "step"
        } else {
            "steps"
        };
        let listed = super::waits::listed(&uncounted);
        text += &format!(", not counting {steps} {listed}");
    }
    if plan.steps.iter().any(|s| s.pr) {
        let not = if uncounted.is_empty() {
            "not counting"
        } else {
            "nor"
        };
        text += &format!(", {not} its pull request steps' rounds");
    }
    estimate.text = text;
    estimate
}

/// `step`'s estimate, on the `members` it may go to. A step that names no model or effort
/// takes a member's: its owner's default, else for the effort its model's own.
fn step_estimate(step: &Step, members: &[&PeerInfo]) -> StepEstimate {
    let choice = |peer: &PeerInfo| crate::models::choice(&peer.models, step.provider);
    let model_of = |peer: &PeerInfo| choice(peer).pick(None).ok().flatten();
    let model = step.model.clone().or_else(|| agreed(members, model_of));
    let effort_of = |peer: &PeerInfo| {
        let own = || own_effort(peer, step.provider, model.as_deref()?);
        choice(peer).pick_effort(None).ok().flatten().or_else(own)
    };
    let effort = step.effort.clone().or_else(|| agreed(members, effort_of));
    let menu = Menu::of_peers(step.provider, members.iter().copied());
    let listed = model.as_deref().and_then(|model| menu.find(model));
    let copilot = step.provider == Provider::Copilot;
    let premium_requests = listed.filter(|_| copilot).and_then(|item| item.multiplier);
    let attempts = step.attempts.unwrap_or(1).clamp(1, MAX_ATTEMPTS);
    let mut on = match &model {
        Some(model) => model.clone(),
        None => "its member's default model".to_owned(),
    };
    if !copilot {
        on += &format!(" on {}", step.provider);
    }
    if let Some(effort) = &effort {
        on += &format!(", {effort} reasoning");
    }
    let cost = match premium_requests {
        _ if !copilot => format!("{}'s own price", step.provider),
        None => "premium requests not known".to_owned(),
        Some(x) if attempts == 1 || number(x) == "0" => requests(x),
        Some(x) => {
            let most = number(x * f64::from(attempts));
            format!("{}, up to {most} in {attempts} attempts", requests(x))
        }
    };
    StepEstimate {
        step: step.id.clone(),
        provider: step.provider,
        text: format!("{}: {on}: {cost}", step.id),
        model,
        effort,
        premium_requests,
        attempts,
    }
}

/// The reasoning effort `peer`'s account lists as `provider`'s `model`'s own.
fn own_effort(peer: &PeerInfo, provider: Provider, model: &str) -> Option<String> {
    let listed = peer.offers.get(&provider)?;
    let offered = listed.iter().find(|m| m.id.eq_ignore_ascii_case(model))?;
    offered.default_effort.clone()
}

/// The connected peers `step` may go to: its peer, else its fallback squad's members; on a
/// squad, its online members that can run it (all of them if none can), those that allow its
/// model and effort first (see [`allowing`]).
fn members<'a>(step: &Step, peers: &'a [PeerInfo], squads: &SquadStore) -> Vec<&'a PeerInfo> {
    let squad = |name: &str| {
        let online = squads.online(name, peers).unwrap_or_default();
        let able: Vec<&PeerInfo> = online
            .iter()
            .copied()
            .filter(|peer| unable(step, peer).is_none())
            .collect();
        allowing(step, if able.is_empty() { online } else { able })
    };
    match &step.target {
        Target::Peer(name) => {
            let found: Vec<&PeerInfo> = peers.iter().filter(|p| &p.name == name).collect();
            match &step.fallback {
                Some(fallback) if found.is_empty() => squad(&fallback.squad),
                _ => found,
            }
        }
        Target::Squad(name) => squad(name),
        Target::Workiq => Vec::new(),
    }
}

/// What each of `members` gives, where they all give the same; none without members.
fn agreed(members: &[&PeerInfo], of: impl Fn(&PeerInfo) -> Option<String>) -> Option<String> {
    let mut each = members.iter().map(|peer| of(peer));
    let first = each.next()??;
    let same = each.all(|other| other.as_deref() == Some(first.as_str()));
    same.then_some(first)
}

/// `x` to two decimals, as premium requests are counted.
fn rounded(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// `x` as a number to read: `15`, `0.33`.
fn number(x: f64) -> String {
    let text = format!("{:.2}", rounded(x));
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// "no premium requests", "1 premium request", "15 premium requests".
fn requests(x: f64) -> String {
    match number(x).as_str() {
        "0" => "no premium requests".to_owned(),
        "1" => "1 premium request".to_owned(),
        n => format!("{n} premium requests"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::models::{ModelChoice, Offered};
    use crate::plan::testing::any_peer;

    /// A model a Copilot account offers at `multiplier` premium requests a session, which
    /// works at medium reasoning unless asked for another.
    fn offered(id: &str, multiplier: &str) -> Offered {
        Offered {
            id: id.into(),
            name: id.into(),
            multiplier: Some(multiplier.into()),
            default_effort: Some("medium".into()),
            ..Default::default()
        }
    }

    /// Issue #2269: before a plan starts, each model step says the model and reasoning effort
    /// it runs on, as they resolve (its own, its plan's, its agent's model, else the default
    /// of the members it may go to where they agree, and for the effort its model's own), and
    /// the premium requests a session on its model costs, as their Copilot accounts list it,
    /// up to its attempts. The plan says its total, and what it doesn't count: a model no
    /// member lists with its cost, a provider with its own price, and pull request steps'
    /// rounds. Sign-offs and pull request steps run no model.
    #[test]
    fn each_model_step_says_its_model_effort_and_premium_requests_and_the_plan_its_total() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        skills
            .add_agent(
                "arch",
                "---\ndescription: Architect\nmodel: claude-opus-5.5\n---\nDesign it.",
            )
            .unwrap();
        let listed = vec![
            offered("claude-opus-5.5", "15"),
            offered("claude-sonnet-5.5", "1"),
            offered("gpt-5-mini", "0"),
        ];
        let defaulting = |model: &str| ModelChoice {
            default: Some(model.into()),
            ..Default::default()
        };
        let both = vec![Provider::Copilot, Provider::Claude];
        let mut w1 = any_peer("w1", both, &["app"]);
        w1.offers = BTreeMap::from([(Provider::Copilot, listed.clone())]);
        w1.models = BTreeMap::from([(Provider::Copilot, defaulting("claude-sonnet-5.5"))]);
        let mut w2 = any_peer("w2", vec![Provider::Copilot], &["app"]);
        w2.offers = BTreeMap::from([(Provider::Copilot, listed)]);
        w2.models = BTreeMap::from([(Provider::Copilot, defaulting("gpt-5-mini"))]);
        let peers = [w1, w2];
        let mut squads = SquadStore::default();
        let members = vec!["w1".into(), "w2".into()];
        squads.set("devs", members).unwrap();
        let plan = Plan::parse(
            "effort: high\n\
             fix @w1:app model=claude-opus-5.5 verify=test attempts=3 Fix the parser\n\
             docs @w1:app model=claude-sonnet-5.5 effort=medium Update the docs\n\
             bump @w1:app model=gpt-5-mini effort=low Bump the version\n\
             tidy @w1:app Tidy it\n\
             design @w1:app agent=arch Design it\n\
             look #devs:app Look around\n\
             review #devs:app model=o9 Review it\n\
             ask @w1:app using claude model=claude-opus-5.5 Ask Claude\n\
             ok after fix approve @me Approve it\n\
             ship after fix pr @w1:app",
        )
        .unwrap();
        let planned = estimate(&plan, &peers, &squads, &skills);
        let said: Vec<&str> = planned.steps.iter().map(|s| s.text.as_str()).collect();
        let expected = [
            "fix: claude-opus-5.5, high reasoning: 15 premium requests, up to 45 in 3 attempts",
            "docs: claude-sonnet-5.5, medium reasoning: 1 premium request",
            "bump: gpt-5-mini, low reasoning: no premium requests",
            "tidy: claude-sonnet-5.5, high reasoning: 1 premium request",
            "design: claude-opus-5.5, high reasoning: 15 premium requests",
            "look: its member's default model, high reasoning: premium requests not known",
            "review: o9, high reasoning: premium requests not known",
            "ask: claude-opus-5.5 on claude, high reasoning: claude's own price",
        ];
        assert_eq!(said, expected);
        assert_eq!(
            (planned.premium_requests, planned.most_premium_requests),
            (32.0, 62.0)
        );
        assert_eq!(
            planned.text,
            "In all: about 32 premium requests, up to 62 with every attempt, not counting steps \
             look, review and ask, nor its pull request steps' rounds"
        );
        assert_eq!(
            serde_json::to_value(&planned.steps[0]).unwrap(),
            serde_json::json!({
                "step": "fix", "provider": "copilot", "model": "claude-opus-5.5", "effort": "high",
                "premium_requests": 15.0, "attempts": 3, "text": expected[0],
            })
        );

        // A step that names no effort, on a member whose owner sets none: its model's own.
        let solo = Plan::parse("solo @w1:app model=claude-opus-5.5 Do it").unwrap();
        let alone = estimate(&solo, &peers, &squads, &skills);
        assert_eq!(
            alone.steps[0].text,
            "solo: claude-opus-5.5, medium reasoning: 15 premium requests"
        );
        assert_eq!(alone.text, "In all: about 15 premium requests");
        // No cost known, and no model step.
        let unknown = Plan::parse("a @w1:app model=o9 Do it").unwrap();
        let unpriced = estimate(&unknown, &peers, &squads, &skills);
        assert_eq!(unpriced.text, "In all: premium requests not known");
        let signoff = Plan::parse("ok approve @me Approve it").unwrap();
        let none = estimate(&signoff, &peers, &squads, &skills);
        assert_eq!(none, Estimate::default());
    }
}
