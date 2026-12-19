//! Agent suggestions in a lead session (#3047): the owner asks which of the factory's agents
//! fits the work they describe, by the factory's reuse rules (#3046, see
//! [`crate::factory::matching`]). They get the one release picked, with why it fits; or, when
//! several fit or none wholly, the candidates ranked with their gaps, to choose one or draft a
//! new agent; or, when none fits, a new agent prefilled from their goal. They may use an agent,
//! create the prefilled draft, or dismiss the suggestion. Using an agent or creating the draft
//! needs their confirmation; without it nothing changes. None of it grants access, releases or
//! deploys anything, and none of it goes into the session's messages or the lead's turns: it is
//! kept on the session, which only its owner reads.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Role, Session, Sessions, new_id};
use crate::factory::blueprint::{self, Catalog, Problem};
use crate::factory::matching::{self, DraftSuggestion, Fit, Matched};
use crate::factory::reuse;
use crate::factory::store::{self, Draft, FactoryStore, Lifecycle, Provenance};
use crate::factory::{conflict, invalid, runner};

/// How much of the goal is matched, in characters: as much as a draft's description may be.
pub const MAX_GOAL_CHARS: usize = crate::factory::draft::MAX_DESCRIPTION;
/// The most agents a session remembers the owner dismissed; the oldest go first.
const MAX_DISMISSED: usize = 50;

/// A session's agent suggestion, and the agents its owner dismissed in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestions {
    /// The latest suggestion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    /// Proven agents the owner dismissed: not suggested again in this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed: Vec<String>,
}

impl Suggestions {
    pub fn is_empty(&self) -> bool {
        self.suggestion.is_none() && self.dismissed.is_empty()
    }
}

/// What was suggested for the owner's goal, and what they did with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub id: String,
    pub at_ms: u64,
    /// The goal's needs, as matching read them: each a sentence of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    pub offer: Offer,
    #[serde(default)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Offer {
    /// The one release that covers every need, and why.
    Agent(Fit),
    /// Agents that fit, but not exactly one wholly: the owner chooses one, best first, or
    /// creates the draft instead.
    Choice {
        agents: Vec<Fit>,
        draft: DraftSuggestion,
    },
    /// No agent fits: a new one, prefilled from the goal.
    Draft(DraftSuggestion),
}

impl Offer {
    /// The agents it offers.
    fn agents(&self) -> &[Fit] {
        match self {
            Offer::Agent(fit) => std::slice::from_ref(fit),
            Offer::Choice { agents, .. } => agents,
            Offer::Draft(_) => &[],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    /// Waiting for the owner.
    #[default]
    Shown,
    /// The owner chose this agent's release for the work.
    Used {
        agent: String,
        version: String,
        at_ms: u64,
    },
    /// The owner created the draft, by this name.
    Drafted {
        name: String,
        at_ms: u64,
    },
    Dismissed {
        at_ms: u64,
    },
}

/// The draft created from a suggestion, and what its check found.
#[derive(Debug, Clone)]
pub struct Created {
    pub name: String,
    pub problems: Vec<Problem>,
}

/// The plan step that runs `fit`'s release.
pub fn plan_step(fit: &Fit) -> String {
    format!("agent={}@{}", fit.agent, fit.version)
}

/// Suggests, in session `id`, the agent of `store` that fits `goal` (none: the owner's latest
/// message) by the factory's reuse rules, for the owner whose identity key is `owner_id`: the
/// one picked; else the candidates, with a new agent prefilled from the goal for the profile
/// `catalog` describes; else that new agent alone. Agents dismissed in the session are left
/// out. It replaces the session's suggestion. None if there is no such session at hand.
pub fn suggest(
    sessions: &Sessions,
    id: &str,
    goal: Option<&str>,
    store: &FactoryStore,
    owner_id: &str,
    catalog: &Catalog,
    now_ms: u64,
) -> Result<Option<Session>> {
    let suggested = sessions.update(id, |session| {
        let text = goal_of(session, goal)?;
        let goal = matching::goal(&text)?;
        let needs: Vec<String> = goal.needs.iter().map(ToString::to_string).collect();
        let draft = || matching::draft_suggestion(&text, catalog);
        let offer = match matching::find(store, owner_id, &goal, &session.factory.dismissed)? {
            Matched::Picked(fit) => Offer::Agent(*fit),
            Matched::Choice(agents) => Offer::Choice {
                agents,
                draft: draft(),
            },
            Matched::None => Offer::Draft(draft()),
        };
        session.factory.suggestion = Some(Suggestion {
            id: new_id(),
            at_ms: now_ms,
            needs,
            offer,
            outcome: Outcome::Shown,
        });
        Ok(())
    })?;
    Ok(suggested.map(|(session, ())| session))
}

/// The goal to match: `goal`, else the owner's latest message in `session`; its first
/// [`MAX_GOAL_CHARS`] characters.
fn goal_of(session: &Session, goal: Option<&str>) -> Result<String> {
    let goal = match goal.map(str::trim).filter(|g| !g.is_empty()) {
        Some(goal) => goal,
        None => session
            .messages
            .iter()
            .rev()
            .filter(|m| m.role == Role::Owner && m.answers.is_none())
            .map(|m| m.text.trim())
            .find(|text| !text.is_empty())
            .ok_or_else(|| {
                invalid(
                    "there is no work to match yet: describe it in a message, or send it as goal",
                )
            })?,
    };
    Ok(goal.chars().take(MAX_GOAL_CHARS).collect())
}

/// Session `id` uses an agent of suggestion `suggestion` for its work, if `confirm`: `agent`,
/// one of a choice's that may be used now (none: the one picked). Its release is checked again
/// by the factory's reuse rules for the owner whose identity key is `owner_id`: still the
/// agent's active one, verified, evaluated and authorized here. Without `confirm` nothing
/// changes. Returns the session and the agent; none if there is no such session at hand.
#[allow(clippy::too_many_arguments)]
pub fn use_agent(
    sessions: &Sessions,
    id: &str,
    suggestion: &str,
    agent: Option<&str>,
    confirm: bool,
    store: &FactoryStore,
    owner_id: &str,
    now_ms: u64,
) -> Result<Option<(Session, Fit)>> {
    sessions.update(id, |session| {
        let current = shown(session, suggestion)?;
        let fit = match (&current.offer, agent) {
            (Offer::Draft(draft), _) => {
                return Err(invalid(format!(
                    "no agent here fits this work, so there is none to use: create draft '{}', \
                     or dismiss the suggestion",
                    draft.name
                )));
            }
            (Offer::Agent(fit), None) => fit.clone(),
            (Offer::Choice { agents, .. }, None) => {
                return Err(invalid(format!(
                    "several agents may fit, so name the one to use as agent: {}",
                    usable_names(agents)
                )));
            }
            (offer, Some(name)) => {
                let Some(fit) = offer.agents().iter().find(|f| f.agent == name) else {
                    return Err(invalid(format!(
                        "{name} isn't in this suggestion: name one of {}",
                        usable_names(offer.agents())
                    )));
                };
                if !fit.usable {
                    return Err(invalid(format!(
                        "{} {} can't be used yet{}: choose another, or create the draft",
                        fit.agent,
                        fit.version,
                        if fit.notes.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", fit.notes.join("; "))
                        }
                    )));
                }
                fit.clone()
            }
        };
        if !confirm {
            return Err(invalid(format!(
                "nothing changed: send \"confirm\": true to use {} {} for this work",
                fit.agent, fit.version
            )));
        }
        still_usable(store, owner_id, &current.needs, &fit)?;
        current.outcome = Outcome::Used {
            agent: fit.agent.clone(),
            version: fit.version.clone(),
            at_ms: now_ms,
        };
        Ok(fit)
    })
}

/// The agents of `agents` that may be used now, by name, or that there is none.
fn usable_names(agents: &[Fit]) -> String {
    let names: Vec<&str> = agents
        .iter()
        .filter(|f| f.usable)
        .map(|f| f.agent.as_str())
        .collect();
    if names.is_empty() {
        "none of them may be used yet, so create the draft or dismiss the suggestion".into()
    } else {
        names.join(", ")
    }
}

/// Refused, saying why, unless `fit`'s release is still its agent's active one and, matched
/// again against the goal's `needs` by the factory's reuse rules, usable here with nothing
/// before its use.
fn still_usable(store: &FactoryStore, owner_id: &str, needs: &[String], fit: &Fit) -> Result<()> {
    let again = "ask for a new suggestion";
    let Some(state) = store.state(&fit.agent).ok().flatten() else {
        return Err(conflict(format!(
            "the factory no longer has {}: {again}",
            fit.agent
        )));
    };
    if state.state != Lifecycle::Active {
        return Err(conflict(format!(
            "{} is {} now: {again}",
            fit.agent, state.state
        )));
    }
    if state.active_version.as_deref() != Some(fit.version.as_str()) {
        return Err(conflict(format!(
            "{}'s active release is now {}, not {}: {again}",
            fit.agent,
            state.active_version.as_deref().unwrap_or("none"),
            fit.version
        )));
    }
    let found = reuse::find(store, owner_id, &matching::goal_of_needs(needs)?)?;
    if let Some(over) = found.passed_over.iter().find(|p| p.agent == fit.agent) {
        return Err(conflict(format!("{}: {again}", over.why)));
    }
    match found.matches.iter().find(|m| m.agent == fit.agent) {
        Some(m) if m.version == fit.version && matching::usable(m) => Ok(()),
        Some(m) if !m.notes.is_empty() => Err(conflict(format!(
            "{} {} can't be used now ({}): {again}",
            fit.agent,
            fit.version,
            m.notes.join("; ")
        ))),
        _ => Err(conflict(format!(
            "{} {} no longer fits this work here: {again}",
            fit.agent, fit.version
        ))),
    }
}

/// Session `id` dismisses suggestion `suggestion`: the agents it offers aren't suggested in it
/// again. None if there is no such session at hand.
pub fn dismiss(
    sessions: &Sessions,
    id: &str,
    suggestion: &str,
    now_ms: u64,
) -> Result<Option<Session>> {
    let dismissed = sessions.update(id, |session| {
        let current = shown(session, suggestion)?;
        current.outcome = Outcome::Dismissed { at_ms: now_ms };
        let agents: Vec<String> = current
            .offer
            .agents()
            .iter()
            .map(|f| f.agent.clone())
            .collect();
        let dismissed = &mut session.factory.dismissed;
        for agent in agents {
            if !dismissed.contains(&agent) {
                dismissed.push(agent);
            }
        }
        if dismissed.len() > MAX_DISMISSED {
            let over = dismissed.len() - MAX_DISMISSED;
            dismissed.drain(..over);
        }
        Ok(())
    })?;
    Ok(dismissed.map(|(session, ())| session))
}

/// Session `id` creates suggestion `suggestion`'s draft in `store`, if `confirm`: named `name`
/// (none: as suggested), recorded as `by`'s, for the profile `catalog` describes. A draft only:
/// nothing is evaluated, released or deployed. Without `confirm` nothing changes. Returns the
/// session and the draft; none if there is no such session at hand.
#[allow(clippy::too_many_arguments)]
pub fn create_draft(
    sessions: &Sessions,
    id: &str,
    suggestion: &str,
    confirm: bool,
    name: Option<&str>,
    store: &FactoryStore,
    catalog: &Catalog,
    by: &str,
    now_ms: u64,
) -> Result<Option<(Session, Created)>> {
    sessions.update(id, |session| {
        let current = shown(session, suggestion)?;
        let mut draft = match &current.offer {
            Offer::Draft(draft) | Offer::Choice { draft, .. } => draft.clone(),
            Offer::Agent(fit) => {
                return Err(invalid(format!(
                    "{} {} is evaluated and authorized here and covers this work: use it, or \
                     dismiss it to have a new agent suggested",
                    fit.agent, fit.version
                )));
            }
        };
        if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            draft.name = name.to_owned();
        }
        if !confirm {
            return Err(invalid(format!(
                "nothing changed: send \"confirm\": true to create draft '{}'",
                draft.name
            )));
        }
        if let Some(problem) = blueprint::name_problem(&draft.name, catalog) {
            return Err(if problem.code == "name_taken" {
                conflict(format!(
                    "{}: pick another name and send it as name",
                    problem.message
                ))
            } else {
                invalid(format!(
                    "{}: {} and send it as name",
                    problem.message,
                    problem.fix.as_deref().unwrap_or("pick another name")
                ))
            });
        }
        if store.draft_path(&draft.name).exists() || store.state_path(&draft.name).exists() {
            return Err(conflict(format!(
                "'{}' is already another agent or draft of the factory: pick another name and \
                 send it as name",
                draft.name
            )));
        }
        let value = matching::draft_blueprint(&draft, &catalog.providers);
        let saved = Draft {
            blueprint: value.clone(),
            provenance: Provenance {
                source: "lead".into(),
                at: store::now(),
                ..Provenance::default()
            },
            tries: 0,
        };
        store.create_draft(
            &draft.name,
            &saved,
            by,
            "drafted in Lead from the owner's goal",
        )?;
        let problems = runner::draft_problems(store, &draft.name, &value, catalog);
        current.outcome = Outcome::Drafted {
            name: draft.name.clone(),
            at_ms: now_ms,
        };
        Ok(Created {
            name: draft.name,
            problems,
        })
    })
}

/// Session's suggestion `suggestion`, while it waits for the owner; refused, saying what to do,
/// once it is answered or another took its place.
fn shown<'a>(session: &'a mut Session, suggestion: &str) -> Result<&'a mut Suggestion> {
    let Some(current) = session
        .factory
        .suggestion
        .as_mut()
        .filter(|s| s.id == suggestion)
    else {
        return Err(conflict(
            "that isn't this session's latest suggestion: ask for a new suggestion",
        ));
    };
    let answered = match &current.outcome {
        Outcome::Shown => None,
        Outcome::Used { agent, version, .. } => {
            Some(format!("you already chose {agent} {version} for the work"))
        }
        Outcome::Drafted { name, .. } => Some(format!(
            "you already created draft '{name}' from it: open it under Factory"
        )),
        Outcome::Dismissed { .. } => Some("you dismissed this suggestion".to_owned()),
    };
    match answered {
        Some(answered) => Err(conflict(format!(
            "{answered}; ask for a new suggestion for other work"
        ))),
        None => Ok(current),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::develop::{Message, Mode, NewSession};
    use crate::factory::release::tests::Fixture;
    use crate::factory::{RefusalKind, refusal_kind};
    use crate::llm::Provider;
    use serde_json::{Value, json};

    const EXTRACTS: &str = "Extract revenue, operating margin and free cash flow with the page";
    const REUSE: &str = "Extract revenue, operating margin and free cash flow with the page. \
                         Flag risks with the sentence that supports them.";
    const NEW: &str = "Triage flaky integration tests in our nightly builds.\n\
                       - Rerun each failing test three times";

    struct Lead {
        _dir: tempfile::TempDir,
        sessions: Sessions,
        id: String,
        factory: Fixture,
        owner: String,
        // A second agent, the summarizer, when the session has one.
        _other: Option<Fixture>,
    }

    fn released(f: &Fixture) {
        let e = f.evaluated(|v: &mut Value| v["approvers"] = json!(["me"]), false);
        f.release(&e.id, None).unwrap();
        f.approve("1.0.0");
    }

    /// A lead session whose owner described `goal`, and a factory where fin-analyst 1.0.0 is
    /// released by the owner (and, `with_summarizer`, the summarizer 1.0.0 too).
    fn lead_with(goal: &str, with_summarizer: bool) -> Lead {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::in_dir(dir.path().join("develop"));
        let session = sessions
            .create(
                NewSession {
                    title: String::new(),
                    folder: "app".into(),
                    peer: None,
                    project: None,
                    provider: Provider::Copilot,
                    model: None,
                    effort: None,
                    mode: Mode::AskFirst,
                },
                1,
            )
            .unwrap();
        sessions
            .update(&session.id, |s| {
                s.messages.push(Message::owner(goal, 2));
                Ok(())
            })
            .unwrap();
        let factory = Fixture::new();
        released(&factory);
        let other = with_summarizer.then(|| {
            let mut b = Fixture::drafted(factory.store.clone(), "summarizer", "financial-analyst");
            b.owner = factory.owner.clone();
            released(&b);
            b
        });
        let owner = factory.owner.public().to_string();
        Lead {
            _dir: dir,
            sessions,
            id: session.id,
            factory,
            owner,
            _other: other,
        }
    }

    fn lead(goal: &str) -> Lead {
        lead_with(goal, false)
    }

    impl Lead {
        fn suggest(&self) -> Suggestion {
            suggest(
                &self.sessions,
                &self.id,
                None,
                &self.factory.store,
                &self.owner,
                &Catalog::default(),
                3,
            )
            .unwrap()
            .unwrap()
            .factory
            .suggestion
            .unwrap()
        }

        fn use_as(
            &self,
            suggestion: &str,
            agent: Option<&str>,
            confirm: bool,
            owner: &str,
        ) -> Result<Option<(Session, Fit)>> {
            use_agent(
                &self.sessions,
                &self.id,
                suggestion,
                agent,
                confirm,
                &self.factory.store,
                owner,
                4,
            )
        }

        fn use_agent(&self, suggestion: &str, confirm: bool) -> Result<Option<(Session, Fit)>> {
            self.use_as(suggestion, None, confirm, &self.owner)
        }

        fn session(&self) -> Session {
            self.sessions.get(&self.id).unwrap().unwrap()
        }
    }

    fn refusal(e: anyhow::Error) -> (Option<RefusalKind>, String) {
        (refusal_kind(&e), format!("{e:#}"))
    }

    #[test]
    fn work_a_proven_agent_fits_is_offered_to_it_and_used_only_once_confirmed() {
        let lead = lead(REUSE);
        let messages = lead.session().messages;
        let suggestion = lead.suggest();
        let Offer::Agent(fit) = &suggestion.offer else {
            panic!("fin-analyst covers every need: {suggestion:?}");
        };
        assert_eq!(
            (fit.agent.as_str(), fit.version.as_str()),
            ("fin-analyst", "1.0.0")
        );
        assert!(
            fit.why
                .starts_with("fin-analyst 1.0.0 covers all 2 of your goal's needs, by R1 and R2"),
            "{}",
            fit.why
        );
        assert_eq!(suggestion.needs.len(), 2);

        let unconfirmed = lead.use_agent(&suggestion.id, false).unwrap_err();
        assert_eq!(
            refusal(unconfirmed),
            (
                Some(RefusalKind::Invalid),
                "nothing changed: send \"confirm\": true to use fin-analyst 1.0.0 for this work"
                    .into()
            )
        );
        assert_eq!(
            lead.session().factory.suggestion.unwrap().outcome,
            Outcome::Shown
        );

        let (session, used) = lead.use_agent(&suggestion.id, true).unwrap().unwrap();
        assert_eq!(plan_step(&used), "agent=fin-analyst@1.0.0");
        assert_eq!(
            session.factory.suggestion.unwrap().outcome,
            Outcome::Used {
                agent: "fin-analyst".into(),
                version: "1.0.0".into(),
                at_ms: 4
            }
        );
        // The conversation is as it was, and nothing was deployed.
        assert_eq!(session.messages, messages);
        let state = lead.factory.store.state("fin-analyst").unwrap().unwrap();
        assert!(state.deployments.is_empty());
    }

    #[test]
    fn when_several_agents_fit_the_owner_chooses_one_or_drafts_a_new_one() {
        let lead = lead_with(EXTRACTS, true);
        let suggestion = lead.suggest();
        let Offer::Choice { agents, draft } = &suggestion.offer else {
            panic!("both cover it, so none is picked: {suggestion:?}");
        };
        let names: Vec<&str> = agents.iter().map(|f| f.agent.as_str()).collect();
        assert_eq!(names, ["fin-analyst", "summarizer"]);
        assert!(!draft.name.is_empty(), "a draft is offered too");

        assert_eq!(
            refusal(lead.use_agent(&suggestion.id, true).unwrap_err()),
            (
                Some(RefusalKind::Invalid),
                "several agents may fit, so name the one to use as agent: fin-analyst, \
                 summarizer"
                    .into()
            )
        );
        assert_eq!(
            refusal(
                lead.use_as(&suggestion.id, Some("other"), true, &lead.owner)
                    .unwrap_err()
            ),
            (
                Some(RefusalKind::Invalid),
                "other isn't in this suggestion: name one of fin-analyst, summarizer".into()
            )
        );
        let (session, used) = lead
            .use_as(&suggestion.id, Some("summarizer"), true, &lead.owner)
            .unwrap()
            .unwrap();
        assert_eq!(plan_step(&used), "agent=summarizer@1.0.0");
        assert_eq!(
            session.factory.suggestion.unwrap().outcome,
            Outcome::Used {
                agent: "summarizer".into(),
                version: "1.0.0".into(),
                at_ms: 4
            }
        );

        // Dismissing a choice dismisses each agent it offered.
        let next = lead.suggest();
        let session = dismiss(&lead.sessions, &lead.id, &next.id, 5)
            .unwrap()
            .unwrap();
        assert_eq!(session.factory.dismissed, ["fin-analyst", "summarizer"]);
        assert!(matches!(lead.suggest().offer, Offer::Draft(_)));
    }

    #[test]
    fn a_dismissed_agent_is_not_suggested_again_in_the_session() {
        let lead = lead(REUSE);
        let messages = lead.session().messages;
        let first = lead.suggest();
        let session = dismiss(&lead.sessions, &lead.id, &first.id, 4)
            .unwrap()
            .unwrap();
        assert_eq!(session.factory.dismissed, ["fin-analyst"]);
        assert_eq!(
            session.factory.suggestion.unwrap().outcome,
            Outcome::Dismissed { at_ms: 4 }
        );
        assert_eq!(session.messages, messages);

        let next = lead.suggest();
        assert!(
            matches!(&next.offer, Offer::Draft(_)),
            "no other agent fits: {next:?}"
        );
        // The answered suggestion can't be used any more.
        assert_eq!(
            refusal(lead.use_agent(&first.id, true).unwrap_err()),
            (
                Some(RefusalKind::Conflict),
                "that isn't this session's latest suggestion: ask for a new suggestion".into()
            )
        );
    }

    #[test]
    fn work_no_proven_agent_fits_gets_a_draft_created_only_once_confirmed() {
        let lead = lead(NEW);
        let suggestion = lead.suggest();
        let Offer::Draft(draft) = &suggestion.offer else {
            panic!("nothing fits: {suggestion:?}");
        };
        assert_eq!(draft.name, "triage-flaky-integration");
        assert_eq!(
            draft.purpose,
            "Triage flaky integration tests in our nightly builds"
        );
        assert_eq!(draft.requirements.len(), 2);

        let catalog = Catalog::default();
        let create = |confirm, name| {
            create_draft(
                &lead.sessions,
                &lead.id,
                &suggestion.id,
                confirm,
                name,
                &lead.factory.store,
                &catalog,
                "alice",
                4,
            )
        };
        let unconfirmed = create(false, None).unwrap_err();
        assert_eq!(
            refusal(unconfirmed),
            (
                Some(RefusalKind::Invalid),
                "nothing changed: send \"confirm\": true to create draft \
                 'triage-flaky-integration'"
                    .into()
            )
        );
        assert_eq!(
            lead.factory
                .store
                .draft("triage-flaky-integration")
                .unwrap(),
            None
        );

        // A name the factory has is refused, saying what to do next.
        let taken = create(true, Some("fin-analyst")).unwrap_err();
        assert_eq!(
            refusal(taken),
            (
                Some(RefusalKind::Conflict),
                "'fin-analyst' is already another agent or draft of the factory: pick another \
                 name and send it as name"
                    .into()
            )
        );

        let (session, created) = create(true, None).unwrap().unwrap();
        assert_eq!(created.name, "triage-flaky-integration");
        let saved = lead
            .factory
            .store
            .draft("triage-flaky-integration")
            .unwrap()
            .expect("the draft, in the owner's factory");
        assert_eq!(saved.provenance.source, "lead");
        assert_eq!(saved.blueprint["capabilities"]["access"], "read-only");
        let state = lead
            .factory
            .store
            .state("triage-flaky-integration")
            .unwrap()
            .unwrap();
        assert_eq!(
            (state.state, state.active_version),
            (Lifecycle::Draft, None),
            "a draft only: nothing released"
        );
        assert!(
            created.problems.iter().any(|p| p.error),
            "its eval cases are left to write"
        );
        assert_eq!(
            session.factory.suggestion.unwrap().outcome,
            Outcome::Drafted {
                name: "triage-flaky-integration".into(),
                at_ms: 4
            }
        );
    }

    #[test]
    fn a_suggestion_whose_release_changed_says_to_ask_for_a_new_one() {
        let lead = lead(REUSE);
        let suggestion = lead.suggest();
        lead.factory
            .store
            .update_state("fin-analyst", |s| {
                s.active_version = Some("2.0.0".into());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            refusal(lead.use_agent(&suggestion.id, true).unwrap_err()),
            (
                Some(RefusalKind::Conflict),
                "fin-analyst's active release is now 2.0.0, not 1.0.0: ask for a new suggestion"
                    .into()
            )
        );
        assert_eq!(
            lead.session().factory.suggestion.unwrap().outcome,
            Outcome::Shown
        );
    }

    #[test]
    fn using_an_agent_checks_its_release_again_by_the_reuse_rules() {
        let lead = lead(REUSE);
        let suggestion = lead.suggest();
        // Matched again for another owner, the release isn't authorized: it is refused, and
        // the suggestion still waits.
        let e = lead
            .use_as(&suggestion.id, None, true, "someone-else")
            .unwrap_err();
        let (kind, text) = refusal(e);
        assert_eq!(kind, Some(RefusalKind::Conflict));
        assert!(
            text.contains("not this owner's: it isn't authorized here: ask for a new suggestion"),
            "{text}"
        );
        assert_eq!(
            lead.session().factory.suggestion.unwrap().outcome,
            Outcome::Shown
        );
    }

    #[test]
    fn a_session_with_no_work_described_says_how_to_give_it() {
        let lead = lead(REUSE);
        lead.sessions
            .update(&lead.id, |s| {
                s.messages.clear();
                Ok(())
            })
            .unwrap();
        let none = suggest(
            &lead.sessions,
            &lead.id,
            None,
            &lead.factory.store,
            &lead.owner,
            &Catalog::default(),
            3,
        )
        .unwrap_err();
        assert_eq!(
            refusal(none),
            (
                Some(RefusalKind::Invalid),
                "there is no work to match yet: describe it in a message, or send it as goal"
                    .into()
            )
        );
    }
}
