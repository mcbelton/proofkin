//! Which factory agents a plan's model steps could act as (#3048): what drafting and editing a
//! plan recommend, and accepting, changing or declining a recommendation.
//!
//! The agents and their matching rules are Lead's ([`crate::factory::matching`], #3046):
//! only releases the owner may use ([`reuse::usable`]: signed by the owner's key, on a report
//! the owner's agent signed), an agent suits a step when [`reuse`] finds it fits the step's
//! words, they rank as [`reuse::ranked`] ranks them, and why one fits is said as Lead says it
//! ([`matching::fit_with`]), so a plan and Lead recommend the same agent for the same work. A
//! release another key signed, or an import that rests on its publisher's report, is never
//! recommended. A step is recommended an agent only when it runs a model
//! ([`super::Step::runs_model`]) and has no `agent=`: an `agent=` the owner wrote is theirs and
//! is never replaced (it is listed in [`Picks::kept`]). Where the step names a connected peer,
//! the folder it runs in must also give what the agent needs, and a peer that is a deployed
//! agent is recommended only the release it runs.
//!
//! Accepting writes `agent=name@version` on the step, the exact release that was shown, and
//! is refused if that is no longer what the step is recommended; changing writes another of the
//! agents that suit it. Either way the step then acts as that release, which running the plan
//! checks again by the same rules ([`crate::skills::Skills::agent_release`]). Declining one
//! remembers it for the step's words, in the factory's folder, so it isn't recommended for
//! them again.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Plan, Step, Target};
use crate::agent::PeerInfo;
use crate::factory::blueprint::Capabilities;
use crate::factory::matching::{self, Fit};
use crate::factory::release;
use crate::factory::reuse::{self, Goal, Usable};
use crate::factory::store::{FactoryStore, read_json, write_json};
use crate::factory::{conflict, invalid, not_found};
use crate::llm::Access;
use crate::protocol::EvalSummary;
use crate::skills::Skills;
use crate::store::FileLock;

/// The most declines kept: the oldest go first.
const MAX_DECLINES: usize = 1000;

/// A release the owner may use, as Lead's matching finds it, with its evaluation.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub release: Usable,
    /// The evaluation it stands on: one the owner's agent signed.
    pub eval: Option<EvalSummary>,
}

impl Candidate {
    /// What a plan step writes to act as exactly this release: `agent=` this.
    pub fn pin(&self) -> String {
        format!("{}@{}", self.release.agent, self.release.version)
    }
}

/// The releases of `store` the owner whose identity key is `owner_id` may use
/// ([`reuse::usable`]), each with its evaluation. None when the factory can't be read.
pub fn candidates(store: &FactoryStore, owner_id: &str) -> Vec<Candidate> {
    reuse::usable(store, owner_id)
        .unwrap_or_default()
        .into_iter()
        .map(|release| {
            let eval = Some(crate::factory::catalog::summary_of(release.report()));
            Candidate { release, eval }
        })
        .collect()
}

/// [`candidates`] of `profile`'s factory `store`, for `profile`'s owner: its identity key is
/// read only when the factory has an agent.
pub fn candidates_of(profile: &crate::profile::Profile, store: &FactoryStore) -> Vec<Candidate> {
    if !store.names().is_ok_and(|names| !names.is_empty()) {
        return Vec::new();
    }
    match profile.identity() {
        Ok(key) => candidates(store, &key.public().to_string()),
        Err(_) => Vec::new(),
    }
}

/// What the folder a step runs in gives its tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub access: Access,
    pub checks: Vec<String>,
    pub mcp: Vec<String>,
}

/// What an agent needs where it works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Needs {
    /// The folder access its tasks need.
    pub access: Access,
    /// The MCP servers its tasks use.
    pub mcp: Vec<String>,
    /// The folder checks its tasks run.
    pub checks: Vec<String>,
    /// The Microsoft 365 sources its tasks read.
    pub m365: Vec<String>,
    /// Whether it hands work to other agents.
    pub delegate: bool,
    /// All of it in a line, as its release's sign-off request says it.
    pub text: String,
}

impl Needs {
    fn of(caps: &Capabilities) -> Self {
        Self {
            access: caps.access,
            mcp: caps.mcp.iter().map(|m| m.server.clone()).collect(),
            checks: caps.checks.clone(),
            m365: caps.workiq.clone(),
            delegate: caps.delegate,
            text: release::capabilities_text(caps),
        }
    }
}

/// A proven agent that suits a step, and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Match {
    pub agent: String,
    pub version: String,
    /// `name@version`: what `agent=` pins.
    pub pin: String,
    pub title: String,
    /// Why it suits the step, a reason a line: Lead's reason first.
    pub why: Vec<String>,
    pub needs: Needs,
    /// How it fits, as [`reuse`] weighs it, for ranking.
    #[serde(skip)]
    fit: reuse::Match,
}

/// The agent a step is recommended, and the others that suit it too.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recommendation {
    pub step: String,
    #[serde(flatten)]
    pub pick: Match,
    /// What **Change** offers instead, best first.
    pub others: Vec<Match>,
}

/// A step that acts as the agent its `agent=` names, which no recommendation replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub step: String,
    pub agent: String,
    /// The factory release it acts as, as running the plan reads it: the one `agent=` pins, or
    /// its agent's active release. None: it isn't a factory agent, or it is unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// Why it can't act as that agent, as running the plan refuses it (an unknown or retired
    /// release, one that doesn't verify): the run uses no other release instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl Picks {
    /// These picks with the release each kept step acts as, or why it is unavailable, as
    /// `skills` (the profile's, which running the plan reads too) give it (#3048).
    pub fn with_releases(mut self, skills: &Skills) -> Self {
        for kept in &mut self.kept {
            match skills.agent(&kept.agent) {
                Ok(agent) => kept.release = agent.version,
                Err(e) => kept.unavailable = Some(format!("{e:#}")),
            }
        }
        self
    }
}

/// What a plan's steps are recommended.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Picks {
    pub recommendations: Vec<Recommendation>,
    pub kept: Vec<Kept>,
}

/// Steps' recommendations the owner declined: an agent for a step's words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declines {
    #[serde(default)]
    pub declined: Vec<Declined>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declined {
    /// The SHA-256 of the step's words, as [`words_key`] gives it.
    pub words: String,
    pub agent: String,
}

impl Declines {
    /// Those kept in `store`'s folder; none when there are none or they can't be read.
    pub fn of(store: &FactoryStore) -> Self {
        read_json(&path(store.root()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn has(&self, step: &Step, agent: &str) -> bool {
        let key = words_key(step.own_text());
        self.declined
            .iter()
            .any(|d| d.words == key && d.agent == agent)
    }
}

fn path(root: &Path) -> PathBuf {
    root.join("plan-declines.json")
}

/// A step's words as declines know them: the same whatever their case and spacing.
fn words_key(text: &str) -> String {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    crate::evidence::sha256_hex(words.join(" ").as_bytes())
}

/// What `plan`'s steps are recommended of `agents`, with `peers` the connected peers whose
/// folders steps that name them run in.
pub fn recommend(
    plan: &Plan,
    agents: &[Candidate],
    peers: &[PeerInfo],
    declines: &Declines,
) -> Picks {
    let mut picks = Picks::default();
    for step in &plan.steps {
        if let Some(agent) = &step.agent {
            if step.runs_model() {
                picks.kept.push(Kept {
                    step: step.id.clone(),
                    agent: agent.clone(),
                    release: None,
                    unavailable: None,
                });
            }
            continue;
        }
        let mut found = suits(step, agents, peers, declines).into_iter();
        if let Some(pick) = found.next() {
            picks.recommendations.push(Recommendation {
                step: step.id.clone(),
                pick,
                others: found.collect(),
            });
        }
    }
    picks
}

/// The agents that suit `step`, best first, leaving out those declined for its words and,
/// when its peer is a deployed agent, every release but the one it runs.
fn suits(step: &Step, agents: &[Candidate], peers: &[PeerInfo], declines: &Declines) -> Vec<Match> {
    if !step.runs_model() || step.agent.is_some() {
        return Vec::new();
    }
    let peer = peer_of(step, peers);
    let folder = peer.and_then(|peer| folder_on(step, peer));
    let deployed = peer.and_then(|peer| peer.agent.as_deref());
    matches(step.own_text(), folder.as_ref(), agents)
        .into_iter()
        .filter(|m| !declines.has(step, &m.agent))
        .filter(|m| deployed.is_none_or(|deployed| m.pin == deployed))
        .collect()
}

/// The agents of `agents` that fit work `text` by Lead's rules ([`reuse`]) and whose needs
/// `folder` (None: not known yet) gives, best first as [`reuse::ranked`] ranks them.
fn matches(text: &str, folder: Option<&Folder>, agents: &[Candidate]) -> Vec<Match> {
    let Ok(goal) = Goal::new(text, &[]) else {
        return Vec::new();
    };
    let mut found: Vec<Match> = agents
        .iter()
        .filter_map(|candidate| {
            let fit = candidate.release.fit(&goal)?;
            let bp = &candidate.release.blueprint;
            let caps = &bp.capabilities;
            let gives = match folder {
                Some(folder) => Some(gives(caps, folder)?),
                None => None,
            };
            let lead = matching::fit_with(&fit, &bp.purpose, goal.needs.len());
            Some(Match {
                agent: lead.agent.clone(),
                version: lead.version.clone(),
                pin: candidate.pin(),
                title: lead.title.clone(),
                why: reasons(candidate, &lead, gives),
                needs: Needs::of(caps),
                fit,
            })
        })
        .collect();
    found.sort_by(|a, b| reuse::ranked(&a.fit, &b.fit));
    found
}

/// What `folder` gives of what `caps` asks for, in words, if it gives all of it.
pub(super) fn gives(caps: &Capabilities, folder: &Folder) -> Option<String> {
    let gives_all = caps.access <= folder.access
        && caps.checks.iter().all(|c| folder.checks.contains(c))
        && caps.mcp.iter().all(|m| folder.mcp.contains(&m.server));
    if !gives_all {
        return None;
    }
    let mut parts = vec![format!("{} access", caps.access)];
    if !caps.checks.is_empty() {
        parts.push(format!("checks {}", caps.checks.join(", ")));
    }
    if !caps.mcp.is_empty() {
        let servers: Vec<&str> = caps.mcp.iter().map(|m| m.server.as_str()).collect();
        parts.push(format!("MCP servers {}", servers.join(", ")));
    }
    Some(format!(
        "Folder {} gives what it needs: {}.",
        folder.name,
        parts.join(", ")
    ))
}

/// Why `candidate` suits a step: Lead's reason, its evaluation, and its folder.
fn reasons(candidate: &Candidate, fit: &Fit, gives: Option<String>) -> Vec<String> {
    let mut why = vec![fit.why.clone()];
    if let Some(e) = &candidate.eval {
        why.push(format!(
            "Release {} passed its evaluation: {:.0}% of the runs of its {} case{} passed{}.",
            fit.version,
            e.pass_rate * 100.0,
            e.cases,
            if e.cases == 1 { "" } else { "s" },
            if e.adversarial_passed {
                ", and every adversarial case"
            } else {
                ""
            }
        ));
    }
    why.push(gives.unwrap_or_else(|| {
        "Its folder is known only once the step is placed: the plan check says there if it \
         lacks an MCP server the agent uses."
            .to_owned()
    }));
    why
}

/// The connected peer `step` names, if any.
fn peer_of<'a>(step: &Step, peers: &'a [PeerInfo]) -> Option<&'a PeerInfo> {
    let Target::Peer(name) = &step.target else {
        return None;
    };
    peers.iter().find(|p| &p.name == name)
}

/// The folder `step` runs in on `peer`, when `peer` has it.
pub(super) fn folder_on(step: &Step, peer: &PeerInfo) -> Option<Folder> {
    let share_name = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    let share = peer.shares.iter().find(|s| s.name == share_name)?;
    Some(Folder {
        name: share.name.clone(),
        access: share.access,
        checks: share.checks.clone(),
        mcp: share.mcp.clone(),
    })
}

/// How the owner takes a recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The agent it recommends, as shown.
    Accept,
    /// Another of the agents that suit the step.
    Change,
}

/// Plan `text` with step `step` acting as `pin` (`name@version`), taken as `choice`. `real` is
/// the plan as checked, peers by their real names, when the page shows some by other names.
/// Refused (as [`crate::factory::Refusal`]s) for a plan that doesn't parse, an unknown step,
/// one that runs no model, one whose `agent=` the owner wrote, and an agent it isn't (or is no
/// longer) recommended.
#[allow(clippy::too_many_arguments)]
pub fn assign(
    text: &str,
    real: &str,
    step: &str,
    pin: &str,
    choice: Choice,
    agents: &[Candidate],
    peers: &[PeerInfo],
    declines: &Declines,
) -> Result<String> {
    let plan = Plan::parse(real).map_err(|e| invalid(format!("{e:#}")))?;
    let Some(found) = plan.steps.iter().find(|s| s.id == step) else {
        return Err(not_found(format!("The plan has no step {step}.")));
    };
    if let Some(agent) = &found.agent {
        return Err(conflict(format!(
            "Step {step} already acts as agent {agent}, which the plan names: a recommendation \
             never replaces it."
        )));
    }
    if !found.runs_model() {
        return Err(invalid(format!(
            "Step {step} runs no model, so no agent can act in it."
        )));
    }
    let suiting = suits(found, agents, peers, declines);
    let ok = match choice {
        Choice::Accept => suiting.first().is_some_and(|m| m.pin == pin),
        Choice::Change => suiting.iter().any(|m| m.pin == pin),
    };
    if !ok {
        let now = suiting
            .first()
            .map(|m| format!("it is now recommended {}", m.pin))
            .unwrap_or_else(|| "no proven agent suits it now".to_owned());
        return Err(conflict(format!(
            "{pin} isn't an agent recommended for step {step} ({now}): check the plan again."
        )));
    }
    let edited = super::conventions::with_option(text, step, &format!("agent={pin}"))
        .ok_or_else(|| not_found(format!("The plan has no step {step}.")))?;
    // What it wrote must read back as that step acting as exactly that release.
    let again = Plan::parse(&edited).map_err(|e| invalid(format!("{e:#}")))?;
    let acts = again
        .steps
        .iter()
        .find(|s| s.id == step)
        .and_then(|s| s.agent.as_deref());
    if acts != Some(pin) {
        return Err(conflict(format!(
            "Step {step} couldn't be given agent={pin}: write it on the step yourself."
        )));
    }
    Ok(edited)
}

/// Remembers in `store`'s folder that `agent` isn't to be recommended for step `step` of plan
/// `text`, the plan as checked.
pub fn decline(store: &FactoryStore, text: &str, step: &str, agent: &str) -> Result<()> {
    let plan = Plan::parse(text).map_err(|e| invalid(format!("{e:#}")))?;
    let Some(found) = plan.steps.iter().find(|s| s.id == step) else {
        return Err(not_found(format!("The plan has no step {step}.")));
    };
    // A pin declines its agent, whatever its release.
    let agent = agent.split('@').next().unwrap_or_default();
    if agent.is_empty() {
        return Err(invalid("Name the agent to decline."));
    }
    let declined = Declined {
        words: words_key(found.own_text()),
        agent: agent.to_owned(),
    };
    let file = path(store.root());
    let _lock = FileLock::acquire(&file)?;
    let mut declines: Declines = read_json(&file)?.unwrap_or_default();
    if !declines.declined.contains(&declined) {
        declines.declined.push(declined);
    }
    let over = declines.declined.len().saturating_sub(MAX_DECLINES);
    declines.declined.drain(..over);
    write_json(&file, &declines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::RefusalKind;
    use crate::factory::refusal_kind;
    use crate::factory::release::tests::Fixture;

    const PLAN: &str = "\
a @x Extract the operating margin from the quarterly reports and flag risks
b after a @x Rename the build script
";

    /// The fixture's `fin-analyst` released and active, with no approvers and no MCP server.
    fn released() -> Fixture {
        let f = Fixture::new();
        let evaluated = f.evaluated(
            |v| {
                v["approvers"] = serde_json::json!([]);
                v["capabilities"]["mcp"] = serde_json::json!([]);
                v["model"]["needs_mcp"] = serde_json::json!(false);
            },
            false,
        );
        f.release(&evaluated.id, None).unwrap();
        f
    }

    /// The fixture's owner's identity key.
    fn owner(f: &Fixture) -> String {
        f.owner.public().to_string()
    }

    fn picks_of(text: &str, agents: &[Candidate], declines: &Declines) -> Picks {
        recommend(&Plan::parse(text).unwrap(), agents, &[], declines)
    }

    fn take(
        text: &str,
        step: &str,
        pin: &str,
        choice: Choice,
        agents: &[Candidate],
    ) -> Result<String> {
        assign(
            text,
            text,
            step,
            pin,
            choice,
            agents,
            &[],
            &Declines::default(),
        )
    }

    #[test]
    fn a_model_step_is_recommended_the_proven_agent_that_suits_it_and_accepting_pins_its_release() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        let picks = picks_of(PLAN, &agents, &Declines::default());
        assert_eq!(picks.recommendations.len(), 1, "{picks:?}");
        let r = &picks.recommendations[0];
        assert_eq!(r.step, "a");
        assert_eq!(r.pick.pin, "fin-analyst@1.0.0");
        // Lead's rules pick it, and Lead's reason comes first (#3046).
        let step = Plan::parse(PLAN).unwrap().steps[0].clone();
        let goal = matching::goal(step.own_text()).unwrap();
        let matching::Matched::Picked(lead) =
            matching::find(&f.store, &owner(&f), &goal, &[]).unwrap()
        else {
            panic!("Lead picks it too");
        };
        assert_eq!(
            (lead.agent.as_str(), lead.version.as_str()),
            ("fin-analyst", "1.0.0")
        );
        assert_eq!(r.pick.why.len(), 3, "{:?}", r.pick.why);
        assert_eq!(r.pick.why[0], lead.why);
        assert!(
            r.pick.why[1].starts_with("Release 1.0.0 passed its evaluation"),
            "{:?}",
            r.pick.why
        );
        assert!(r.pick.needs.text.starts_with("read-only access"));
        let json = serde_json::to_value(&picks).unwrap();
        assert_eq!(json["recommendations"][0]["pin"], "fin-analyst@1.0.0");
        assert_eq!(json["recommendations"][0]["needs"]["access"], "read-only");

        let accepted = take(PLAN, "a", "fin-analyst@1.0.0", Choice::Accept, &agents).unwrap();
        assert_eq!(
            accepted,
            "a @x agent=fin-analyst@1.0.0 Extract the operating margin from the quarterly \
             reports and flag risks\nb after a @x Rename the build script\n"
        );
        let plan = Plan::parse(&accepted).unwrap();
        assert_eq!(plan.steps[0].agent.as_deref(), Some("fin-analyst@1.0.0"));
        assert_eq!(
            plan.steps[0].own_text(),
            Plan::parse(PLAN).unwrap().steps[0].own_text()
        );
        let after = picks_of(&accepted, &agents, &Declines::default());
        assert!(after.recommendations.is_empty(), "{after:?}");
        assert_eq!(
            after.kept,
            [Kept {
                step: "a".into(),
                agent: "fin-analyst@1.0.0".into(),
                release: None,
                unavailable: None,
            }]
        );
        // Changing takes any agent that suits it; one that doesn't is refused.
        let changed = take(PLAN, "a", "fin-analyst@1.0.0", Choice::Change, &agents).unwrap();
        assert_eq!(changed, accepted);
        let stale = take(PLAN, "a", "fin-analyst@0.9.0", Choice::Accept, &agents).unwrap_err();
        assert_eq!(
            refusal_kind(&stale),
            Some(RefusalKind::Conflict),
            "{stale:#}"
        );
    }

    #[test]
    fn an_agent_is_recommended_only_where_the_steps_folder_gives_what_it_needs() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        let text = Plan::parse(PLAN).unwrap().steps[0].own_text().to_owned();
        let reports = Folder {
            name: "reports".into(),
            access: Access::ReadOnly,
            ..Folder::default()
        };
        let there = matches(&text, Some(&reports), &agents);
        assert_eq!(
            there[0].why[2],
            "Folder reports gives what it needs: read-only access."
        );
        let mut with_mcp = agents.clone();
        with_mcp[0].release.blueprint.capabilities.mcp = vec![crate::factory::blueprint::McpAsk {
            server: "pdf".into(),
            tools: vec!["*".into()],
            why: "PDFs".into(),
        }];
        assert!(
            matches(&text, Some(&reports), &with_mcp).is_empty(),
            "a folder without its MCP server doesn't suit it"
        );
        assert_eq!(matches(&text, None, &with_mcp).len(), 1, "not placed yet");
    }

    /// A step on a peer that is a deployed agent is recommended only the release it runs:
    /// another, which that peer would refuse, is neither recommended nor accepted.
    #[test]
    fn a_step_on_a_deployed_peer_is_recommended_only_the_release_it_runs() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        let plan = Plan::parse(PLAN).unwrap();
        let mut x = crate::plan::testing::any_peer(
            "x",
            vec![crate::llm::Provider::Copilot],
            &[crate::shares::DATA_SHARE],
        );
        x.agent = Some("fin-analyst@0.9.0".into());
        let peers = std::slice::from_ref(&x);
        let picks = recommend(&plan, &agents, peers, &Declines::default());
        assert!(picks.recommendations.is_empty(), "{picks:?}");
        for choice in [Choice::Accept, Choice::Change] {
            let refused = assign(
                PLAN,
                PLAN,
                "a",
                "fin-analyst@1.0.0",
                choice,
                &agents,
                peers,
                &Declines::default(),
            )
            .unwrap_err();
            assert_eq!(refusal_kind(&refused), Some(RefusalKind::Conflict));
        }
        x.agent = Some("fin-analyst@1.0.0".into());
        let picks = recommend(
            &plan,
            &agents,
            std::slice::from_ref(&x),
            &Declines::default(),
        );
        assert_eq!(picks.recommendations.len(), 1, "{picks:?}");
        assert_eq!(picks.recommendations[0].pick.pin, "fin-analyst@1.0.0");
    }

    /// #3046's rules: a release signed by another key than the owner's, and an import released
    /// here on its publisher's report alone, not evaluated here, are neither recommended nor
    /// accepted or changed to for a pin.
    #[test]
    fn a_release_another_key_signed_or_an_import_not_evaluated_here_is_never_recommended() {
        let f = released();
        let ours = candidates(&f.store, &owner(&f));
        assert_eq!(
            picks_of(PLAN, &ours, &Declines::default()).recommendations[0]
                .pick
                .pin,
            "fin-analyst@1.0.0",
            "its owner is recommended it"
        );
        let someone = iroh::SecretKey::generate().public().to_string();
        let (_dir, imported, dana) = crate::factory::reuse::tests::imported_on_publishers_report();
        let state = imported.state("fin-analyst").unwrap().unwrap();
        assert_eq!(state.active_version.as_deref(), Some("1.0.0"), "released");
        let dana = dana.public().to_string();
        for (store, owner) in [(&f.store, &someone), (&imported, &dana)] {
            let agents = candidates(store, owner);
            assert!(agents.is_empty(), "{agents:?}");
            assert_eq!(
                picks_of(PLAN, &agents, &Declines::default()),
                Picks::default()
            );
            for choice in [Choice::Accept, Choice::Change] {
                let refused = take(PLAN, "a", "fin-analyst@1.0.0", choice, &agents).unwrap_err();
                assert_eq!(refusal_kind(&refused), Some(RefusalKind::Conflict));
                assert!(
                    refused.to_string().contains("no proven agent suits it now"),
                    "{refused:#}"
                );
            }
        }
    }

    #[test]
    fn an_agent_the_plan_names_is_kept_and_never_replaced_by_a_recommendation() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        let text = "a @x agent=sec Extract the operating margin from the quarterly reports and \
                    flag risks\n";
        let picks = picks_of(text, &agents, &Declines::default());
        assert!(picks.recommendations.is_empty(), "{picks:?}");
        assert_eq!(
            picks.kept,
            [Kept {
                step: "a".into(),
                agent: "sec".into(),
                release: None,
                unavailable: None,
            }]
        );
        for choice in [Choice::Accept, Choice::Change] {
            let refused = take(text, "a", "fin-analyst@1.0.0", choice, &agents).unwrap_err();
            assert_eq!(refusal_kind(&refused), Some(RefusalKind::Conflict));
            assert!(
                refused.to_string().contains("already acts as agent sec"),
                "{refused:#}"
            );
        }
    }

    #[test]
    fn steps_no_proven_agent_suits_get_no_recommendation_and_are_left_as_they_are() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        let text = "a @x Rename the build script\nb approve @me Extract quarterly reports?\n";
        assert_eq!(
            picks_of(text, &agents, &Declines::default()),
            Picks::default()
        );
        assert_eq!(picks_of(PLAN, &[], &Declines::default()), Picks::default());
        let refused = take(text, "a", "fin-analyst@1.0.0", Choice::Accept, &agents).unwrap_err();
        assert_eq!(refusal_kind(&refused), Some(RefusalKind::Conflict));
        assert!(refused.to_string().contains("no proven agent suits it now"));
        let approval = take(text, "b", "fin-analyst@1.0.0", Choice::Accept, &agents).unwrap_err();
        assert_eq!(
            refusal_kind(&approval),
            Some(RefusalKind::Invalid),
            "{approval:#}"
        );
        let unknown = take(text, "z", "fin-analyst@1.0.0", Choice::Accept, &agents).unwrap_err();
        assert_eq!(refusal_kind(&unknown), Some(RefusalKind::NotFound));
    }

    #[test]
    fn a_kept_agent_shows_the_release_it_runs_and_says_when_that_release_is_unavailable() {
        let f = released();
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"))
            .with_factory(f.store.clone())
            .with_factory_owner({
                let id = owner(&f);
                move || Ok(id.clone())
            });
        let text = "\
a @x agent=fin-analyst@1.0.0 Extract the operating margin
b @x agent=fin-analyst Extract the operating margin
c @x agent=fin-analyst@9.9.9 Extract the operating margin
";
        let picks = picks_of(text, &[], &Declines::default()).with_releases(&skills);
        let shown: Vec<_> = picks
            .kept
            .iter()
            .map(|k| {
                (
                    k.step.as_str(),
                    k.release.as_deref(),
                    k.unavailable.is_some(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("a", Some("1.0.0"), false),
                ("b", Some("1.0.0"), false),
                ("c", None, true),
            ]
        );
        let why = picks.kept[2].unavailable.as_deref().unwrap();
        assert!(why.contains("has no release 9.9.9"), "{why}");
        let json = serde_json::to_value(&picks.kept).unwrap();
        assert_eq!(json[0]["release"], "1.0.0");
        assert!(json[0].get("unavailable").is_none(), "{json}");
        assert!(json[2].get("release").is_none(), "{json}");
    }

    #[test]
    fn a_declined_recommendation_is_not_made_again_for_the_same_step_words() {
        let f = released();
        let agents = candidates(&f.store, &owner(&f));
        decline(&f.store, PLAN, "a", "fin-analyst@1.0.0").unwrap();
        decline(&f.store, PLAN, "a", "fin-analyst").unwrap();
        let declines = Declines::of(&f.store);
        assert_eq!(declines.declined.len(), 1, "{declines:?}");
        assert_eq!(picks_of(PLAN, &agents, &declines), Picks::default());
        let refused = assign(
            PLAN,
            PLAN,
            "a",
            "fin-analyst@1.0.0",
            Choice::Accept,
            &agents,
            &[],
            &declines,
        )
        .unwrap_err();
        assert_eq!(refusal_kind(&refused), Some(RefusalKind::Conflict));
        // Other words, as another plan's step, are recommended it still.
        let other = "a @x Flag the risks in the quarterly reports\n";
        assert_eq!(picks_of(other, &agents, &declines).recommendations.len(), 1);
    }
}
