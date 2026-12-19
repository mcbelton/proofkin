//! Matching work the owner describes in a lead session (#3047) by the factory's reuse rules
//! ([`reuse`], #3046): each sentence of the goal is a need, and a release is picked only when
//! exactly one usable release (evaluated by this owner's agent and authorized by them) covers
//! every need with no caveat. When several fit, or none wholly, the candidates are ranked and
//! none is picked: the owner chooses one, or drafts a new agent. Retired agents, releases that
//! don't verify and releases the owner didn't authorize are never matches. When none fits, the
//! goal becomes a [`DraftSuggestion`]: a name, a purpose and requirements, prefilled for a
//! draft the owner may create (see [`draft_blueprint`]). Matching reads the factory; it never
//! changes it, grants access, releases or deploys anything.
//!
//! Plans match a step's words against the factory's [`proven`] agents: the agents whose active
//! release is released here, verified. An agent [`fit`]s when requirements or skills of its
//! released blueprint share the words; the [`best`] fit is the one that shares the most, and
//! why it fits names those requirements and skills.

use std::collections::{BTreeSet, HashSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::factory::blueprint::{
    self, Blueprint, Catalog, MAX_PURPOSE, MAX_REQUIREMENT, MAX_TITLE, Requirement,
};
use crate::factory::invalid;
use crate::factory::release::{self, ReleaseState};
use crate::factory::reuse::{self, Goal, Match, Standing};
use crate::factory::store::{FactoryStore, Lifecycle};
use crate::llm::Provider;

/// The most candidates a suggestion lists when none is picked.
pub const MAX_CANDIDATES: usize = 5;
/// The most requirements a draft suggestion takes from the goal.
pub const MAX_DRAFT_REQUIREMENTS: usize = 10;
/// The name a draft suggestion takes when the goal has no word to name it by.
const FALLBACK_NAME: &str = "new-agent";
/// Words too common to say what work is about.
const STOPWORDS: &[&str] = &[
    "about", "after", "agent", "all", "also", "and", "any", "are", "able", "but", "can", "could",
    "does", "each", "every", "for", "from", "get", "has", "have", "help", "her", "his", "how",
    "into", "its", "just", "like", "make", "many", "more", "most", "much", "must", "need", "new",
    "not", "now", "one", "only", "our", "out", "over", "please", "read", "should", "some", "such",
    "task", "than", "that", "the", "their", "them", "then", "there", "these", "they", "thing",
    "this", "those", "use", "using", "want", "was", "way", "were", "what", "when", "where",
    "which", "while", "who", "why", "will", "with", "work", "would", "write", "you", "your",
];

/// An agent proven here: its active release, released and verified, and its blueprint.
#[derive(Debug, Clone)]
pub struct Proven {
    pub name: String,
    pub version: String,
    pub blueprint: Blueprint,
}

/// Why a proven agent fits a goal: its release, and the requirements and skills of it that
/// share the goal's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenFit {
    pub agent: String,
    pub version: String,
    pub title: String,
    pub purpose: String,
    /// Its requirements that fit the goal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requirements: Vec<Requirement>,
    /// Its skills that fit the goal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The goal's words they share, in the goal's order.
    pub words: Vec<String>,
    /// Why it fits, in a sentence.
    pub why: String,
    pub score: u32,
}

/// A need of the goal an agent covers, and what covers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Covered {
    pub need: String,
    /// The requirements that say it (`R1`, `R2 and R3`).
    pub by: String,
    /// The share of those requirements' runs that passed in its report, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_rate: Option<u32>,
}

/// A need of the goal an agent doesn't cover, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub need: String,
    pub why: String,
}

/// An agent that fits a goal, wholly or in part, as [`reuse`] found it, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fit {
    pub agent: String,
    pub version: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
    /// How its release stands here: `usable`, `needs-approval` or `needs-evaluation`.
    pub standing: String,
    /// Whether the owner may use it for the work now: usable, with nothing before its use.
    pub usable: bool,
    /// The goal's needs it covers.
    pub covered: Vec<Covered>,
    /// The goal's needs it doesn't cover, with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
    /// What stands before its use: a sign-off, an evaluation here, a deprecation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The evaluation report its release passed.
    pub evaluation: String,
    /// Whether this owner's agent made that report.
    pub evaluated_here: bool,
    /// The share of the runs of its cases that passed, in percent, and how many cases.
    pub pass_rate: u32,
    pub cases: usize,
    /// Why it fits, in a sentence.
    pub why: String,
}

/// What matching a goal found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Matched {
    /// Exactly one usable release covers every need: it is picked.
    Picked(Box<Fit>),
    /// Agents fit, but not exactly one wholly: the owner chooses, best first.
    Choice(Vec<Fit>),
    /// No agent fits.
    None,
}

/// A new agent prefilled from a goal no proven agent fits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSuggestion {
    pub name: String,
    pub title: String,
    pub purpose: String,
    pub requirements: Vec<Requirement>,
}

/// The factory's proven agents, by name: each active agent whose active release is released
/// and verifies. Drafts, imported agents not evaluated here, deprecated and retired ones, and
/// any whose release fails to verify are left out.
pub fn proven(store: &FactoryStore) -> Result<Vec<Proven>> {
    let mut found = Vec::new();
    for name in store.names()? {
        let Some(state) = store.state(&name).ok().flatten() else {
            continue;
        };
        let (Lifecycle::Active, Some(version)) = (state.state, state.active_version) else {
            continue;
        };
        if let Some(proven) = proven_release(store, &name, &version) {
            found.push(proven);
        }
    }
    Ok(found)
}

/// Agent `name`'s release `version`, if it is released and verifies.
pub fn proven_release(store: &FactoryStore, name: &str, version: &str) -> Option<Proven> {
    let release = release::load(store, name, version).ok()?;
    if release.state != ReleaseState::Released {
        return None;
    }
    let blueprint = release::blueprint_of(store, name, version).ok()?;
    Some(Proven {
        name: name.to_owned(),
        version: version.to_owned(),
        blueprint,
    })
}

/// The proven agent that fits `goal` best, but none of `dismissed`: the one with the highest
/// score, then the first by name. None when no requirement or skill of any fits it.
pub fn best(goal: &str, proven: &[Proven], dismissed: &[String]) -> Option<ProvenFit> {
    proven
        .iter()
        .filter(|p| !dismissed.contains(&p.name))
        .filter_map(|p| fit(goal, p))
        .max_by(|a, b| a.score.cmp(&b.score).then_with(|| b.agent.cmp(&a.agent)))
}

/// How `proven` fits `goal`, if it does: at least one of its requirements shares two of the
/// goal's words (or all of a shorter one's), or one of its skills is named in the goal, and
/// what fits shares at least a fifth of the goal's words.
pub fn fit(goal: &str, proven: &Proven) -> Option<ProvenFit> {
    let goal_words = words(goal);
    let wanted: HashSet<&str> = goal_words.iter().map(String::as_str).collect();
    if wanted.is_empty() {
        return None;
    }
    let mut shared: HashSet<String> = HashSet::new();
    let mut score = 0u32;
    let mut requirements = Vec::new();
    for r in &proven.blueprint.requirements {
        let own: BTreeSet<String> = words(&r.text).into_iter().collect();
        let common: Vec<&String> = own.iter().filter(|w| wanted.contains(w.as_str())).collect();
        if !common.is_empty() && common.len() >= own.len().min(2) {
            score += common.len() as u32 * 2;
            shared.extend(common.into_iter().cloned());
            requirements.push(r.clone());
        }
    }
    let mut skills = Vec::new();
    for skill in &proven.blueprint.skills {
        let parts = words(&skill.replace(['-', '_', '.'], " "));
        if !parts.is_empty() && parts.iter().all(|p| wanted.contains(p.as_str())) {
            score += parts.len() as u32 * 2;
            shared.extend(parts);
            skills.push(skill.clone());
        }
    }
    if requirements.is_empty() && skills.is_empty() {
        return None;
    }
    let about: BTreeSet<String> = words(&format!(
        "{} {}",
        proven.blueprint.title, proven.blueprint.purpose
    ))
    .into_iter()
    .collect();
    for w in &about {
        if wanted.contains(w.as_str()) {
            score += 1;
            shared.insert(w.clone());
        }
    }
    if shared.len() * 5 < wanted.len() {
        return None;
    }
    let mut seen = HashSet::new();
    let matched: Vec<String> = goal_words
        .into_iter()
        .filter(|w| shared.contains(w) && seen.insert(w.clone()))
        .collect();
    let why = proven_why(
        &proven.name,
        &proven.version,
        &requirements,
        &skills,
        &matched,
    );
    Some(ProvenFit {
        agent: proven.name.clone(),
        version: proven.version.clone(),
        title: proven.blueprint.title.clone(),
        purpose: proven.blueprint.purpose.clone(),
        requirements,
        skills,
        words: matched,
        why,
        score,
    })
}

fn proven_why(
    agent: &str,
    version: &str,
    requirements: &[Requirement],
    skills: &[String],
    words: &[String],
) -> String {
    let mut parts: Vec<String> = requirements
        .iter()
        .map(|r| format!("{} ({})", r.id, r.text))
        .collect();
    parts.extend(skills.iter().map(|s| format!("its skill {s}")));
    format!(
        "{agent} {version} is proven here, and {} fit{} your goal: they share {}.",
        list(&parts),
        if parts.len() == 1 { "s" } else { "" },
        list(words)
    )
}

/// The goal `text` says, as [`reuse`] reads it: each sentence a need. Refused, saying how to
/// describe the work, when it says nothing or a sentence is too long.
pub fn goal(text: &str) -> Result<Goal> {
    Goal::new(text, &[]).map_err(|e| {
        invalid(format!(
            "{e:#}: describe the work in plain sentences of at most {} characters each",
            reuse::MAX_NEED
        ))
    })
}

/// The goal of needs `needs`, as a suggestion kept them (each a sentence of the goal).
pub fn goal_of_needs(needs: &[String]) -> Result<Goal> {
    goal(&needs.join(".\n"))
}

/// The agents of `store` that fit `goal` by [`reuse`]'s rules, for the owner whose identity
/// key is `owner_id`, leaving out the `dismissed` ones: the one picked when exactly one of the
/// rest is usable and covers every need with no caveat, else the rest ranked (at most
/// [`MAX_CANDIDATES`]), else none.
pub fn find(
    store: &FactoryStore,
    owner_id: &str,
    goal: &Goal,
    dismissed: &[String],
) -> Result<Matched> {
    let found = reuse::find(store, owner_id, goal)?;
    let needs = found.needs.len();
    let kept: Vec<&Match> = found
        .matches
        .iter()
        .filter(|m| !dismissed.contains(&m.agent))
        .collect();
    let exact: Vec<&Match> = kept.iter().copied().filter(|m| m.exact()).collect();
    Ok(match exact.as_slice() {
        [one] => Matched::Picked(Box::new(fit_of(store, one, needs))),
        _ if kept.is_empty() => Matched::None,
        _ => Matched::Choice(
            kept.iter()
                .take(MAX_CANDIDATES)
                .map(|m| fit_of(store, m, needs))
                .collect(),
        ),
    })
}

/// Whether match `m` may be used for the work now: usable, with nothing before its use.
pub fn usable(m: &Match) -> bool {
    m.standing == Standing::Usable && m.notes.is_empty()
}

fn percent(share: f64) -> u32 {
    (share.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Match `m`, of a goal of `needs` needs, as a lead session shows it.
fn fit_of(store: &FactoryStore, m: &Match, needs: usize) -> Fit {
    let purpose = release::blueprint_of(store, &m.agent, &m.version)
        .map(|bp| bp.purpose)
        .unwrap_or_default();
    let standing = match m.standing {
        Standing::Usable => "usable",
        Standing::NeedsApproval => "needs-approval",
        Standing::NeedsEvaluation => "needs-evaluation",
    };
    let covered: Vec<Covered> = m
        .covered
        .iter()
        .map(|c| Covered {
            need: c.need.clone(),
            by: c.by.clone(),
            pass_rate: c.pass_rate.map(percent),
        })
        .collect();
    let gaps: Vec<Gap> = m
        .gaps
        .iter()
        .map(|g| Gap {
            need: g.need.clone(),
            why: g.why.clone(),
        })
        .collect();
    let e = &m.evidence;
    let why = why(m, &covered, needs);
    Fit {
        agent: m.agent.clone(),
        version: m.version.clone(),
        title: m.title.clone(),
        purpose,
        standing: standing.into(),
        usable: usable(m),
        covered,
        gaps,
        notes: m.notes.clone(),
        evaluation: e.evaluation.clone(),
        evaluated_here: e.here,
        pass_rate: percent(e.pass_rate),
        cases: e.cases,
        why,
    }
}

fn why(m: &Match, covered: &[Covered], needs: usize) -> String {
    let by: Vec<String> = covered.iter().map(|c| c.by.clone()).collect();
    let covers = match covered.len() {
        0 => format!("covers none of your goal's {needs} needs in full"),
        n if n == needs && n == 1 => format!("covers your goal by {}", list(&by)),
        n if n == needs => format!("covers all {n} of your goal's needs, by {}", list(&by)),
        n => format!("covers {n} of your goal's {needs} needs, by {}", list(&by)),
    };
    let e = &m.evidence;
    let evidence = if e.here {
        format!(
            "its release passed evaluation {} here, {}% of its {} cases' runs passing",
            e.evaluation,
            percent(e.pass_rate),
            e.cases
        )
    } else {
        format!(
            "its release rests on report {}, not an evaluation here",
            e.evaluation
        )
    };
    format!("{} {} {covers}; {evidence}.", m.agent, m.version)
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A draft prefilled from `goal`: a name from its first words, free in the profile `catalog`
/// describes; its first sentence as the purpose; and its sentences and clauses as requirements,
/// at most [`MAX_DRAFT_REQUIREMENTS`].
pub fn draft_suggestion(goal: &str, catalog: &Catalog) -> DraftSuggestion {
    let mut named: Vec<String> = Vec::new();
    for w in words(goal) {
        if w.is_ascii() && w.len() <= 20 && !named.contains(&w) {
            named.push(w);
        }
        if named.len() == 3 {
            break;
        }
    }
    let base = if named.is_empty() {
        FALLBACK_NAME.to_owned()
    } else {
        named.join("-")
    };
    let name = free_name(&base, catalog);
    let title = cut(&capitalized(&base.replace('-', " ")), MAX_TITLE);
    let clauses = clauses(goal);
    let purpose = clauses.first().cloned().unwrap_or_else(|| one_line(goal));
    let mut requirements: Vec<Requirement> = clauses
        .iter()
        .filter(|c| c.chars().any(char::is_alphanumeric))
        .take(MAX_DRAFT_REQUIREMENTS)
        .enumerate()
        .map(|(i, c)| Requirement {
            id: format!("R{}", i + 1),
            text: cut(c, MAX_REQUIREMENT),
        })
        .collect();
    if requirements.is_empty() {
        requirements.push(Requirement {
            id: "R1".into(),
            text: cut(&purpose, MAX_REQUIREMENT),
        });
    }
    DraftSuggestion {
        name,
        title,
        purpose: cut(&purpose, MAX_PURPOSE),
        requirements,
    }
}

/// `base`, or `base-2`, `base-3`... the first that names no agent, draft, profile or peer of
/// the profile `catalog` describes.
fn free_name(base: &str, catalog: &Catalog) -> String {
    let base = if blueprint::name_problem(base, &Catalog::default()).is_some() {
        FALLBACK_NAME
    } else {
        base
    };
    (1..1000)
        .map(|n| {
            if n == 1 {
                base.to_owned()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|name| blueprint::name_problem(name, catalog).is_none())
        .unwrap_or_else(|| format!("{base}-{}", crate::shelves::new_id()))
}

/// A blueprint for `suggestion`'s draft, for a profile signed in to `providers` (none known:
/// every provider): it asks for read-only access and nothing else, and its owner accepts its
/// releases. Its instructions and eval cases are left for the owner to write, so its check
/// lists them as problems.
pub fn draft_blueprint(suggestion: &DraftSuggestion, providers: &BTreeSet<Provider>) -> Value {
    let providers: Vec<Provider> = if providers.is_empty() {
        vec![Provider::Copilot, Provider::Claude, Provider::Codex]
    } else {
        providers.iter().copied().collect()
    };
    json!({
        "schema": blueprint::SCHEMA,
        "name": suggestion.name,
        "title": suggestion.title,
        "purpose": suggestion.purpose,
        "requirements": suggestion.requirements,
        "instructions": format!(
            "{}. Meet every requirement, and say plainly what you couldn't do and why.",
            suggestion.purpose.trim_end_matches(['.', '!', '?'])
        ),
        "capabilities": { "access": "read-only", "delegate": false },
        "model": { "providers": providers, "needs_mcp": false, "prefer": "cost" },
        "evals": { "cases": [] },
        "approvers": ["me"],
    })
}

/// The words of `text` that say what it is about: lowercase, of three characters or more,
/// without the most common ones, a plural `s` dropped; in the order they come.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .map(|w| stem(&w))
        .filter(|w| w.chars().count() >= 3 && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

fn stem(word: &str) -> String {
    match word.strip_suffix('s') {
        Some(rest) if rest.chars().count() >= 3 && !rest.ends_with('s') => rest.to_owned(),
        _ => word.to_owned(),
    }
}

/// The sentences and clauses of `text`, each on one line: split at line ends, semicolons, and
/// sentence ends followed by a space, without list bullets or numbers.
fn clauses(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut current = String::new();
        let mut chars = without_number(line).chars().peekable();
        while let Some(c) = chars.next() {
            let ends = match c {
                ';' => true,
                '.' | '!' | '?' => chars.peek().is_none_or(|n| n.is_whitespace()),
                _ => false,
            };
            if ends {
                push_clause(&mut found, &current);
                current.clear();
            } else {
                current.push(c);
            }
        }
        push_clause(&mut found, &current);
    }
    found
}

/// `line` without the number that marks it an item of a numbered list (`1.`, `12)`), keeping
/// the numbers it says (`2026 reports`, `100% coverage`, `1.5 hours`).
fn without_number(line: &str) -> &str {
    let line = line.trim_start();
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = line.len() - rest.len();
    match rest.strip_prefix(['.', ')']) {
        Some(item)
            if (1..=3).contains(&digits) && item.chars().next().is_none_or(char::is_whitespace) =>
        {
            item
        }
        _ => line,
    }
}

fn push_clause(found: &mut Vec<String>, clause: &str) {
    let trimmed = clause.trim().trim_start_matches(['-', '*', '•']).trim();
    let line = one_line(trimmed);
    if !line.is_empty() {
        found.push(line);
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.push('…');
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::release::ReleaseState;
    use crate::factory::release::tests::Fixture;
    use serde_json::json;

    const EXTRACTS: &str = "Extract revenue, operating margin and free cash flow with the page";
    const FLAGS: &str = "Flag risks with the sentence that supports them";

    /// The fixture's draft released with the owner its only approver, and signed off.
    fn released(f: &Fixture) {
        let e = f.evaluated(|v: &mut Value| v["approvers"] = json!(["me"]), false);
        let release = f.release(&e.id, None).unwrap();
        if release.state == ReleaseState::PendingApproval {
            f.approve(&release.manifest.version);
        }
    }

    fn owner(f: &Fixture) -> String {
        f.owner.public().to_string()
    }

    fn lead_goal(text: &str) -> Goal {
        goal(text).unwrap()
    }

    #[test]
    fn lead_matching_picks_the_one_release_that_covers_every_need_and_says_why() {
        let f = Fixture::new();
        released(&f);
        let g = lead_goal(&format!("{EXTRACTS}. {FLAGS}."));
        let Matched::Picked(fit) = find(&f.store, &owner(&f), &g, &[]).unwrap() else {
            panic!("fin-analyst covers every need");
        };
        assert_eq!(
            (fit.agent.as_str(), fit.version.as_str()),
            ("fin-analyst", "1.0.0")
        );
        assert!(fit.usable);
        assert_eq!(fit.standing, "usable");
        assert!(fit.gaps.is_empty());
        let by: Vec<(&str, Option<u32>)> = fit
            .covered
            .iter()
            .map(|c| (c.by.as_str(), c.pass_rate))
            .collect();
        assert_eq!(by, [("R1", Some(100)), ("R2", Some(100))]);
        assert!(fit.evaluated_here);
        assert!(
            fit.why
                .starts_with("fin-analyst 1.0.0 covers all 2 of your goal's needs, by R1 and R2"),
            "{}",
            fit.why
        );
        assert!(
            fit.why
                .contains(&format!("passed evaluation {} here", fit.evaluation))
        );

        // Dismissed, it isn't offered again.
        assert_eq!(
            find(&f.store, &owner(&f), &g, &["fin-analyst".into()]).unwrap(),
            Matched::None
        );
        // A release that isn't this owner's is never a match.
        assert_eq!(
            find(&f.store, "someone-else", &g, &[]).unwrap(),
            Matched::None
        );
    }

    #[test]
    fn lead_matching_ranks_the_candidates_when_several_fit_and_picks_none() {
        let a = Fixture::new();
        let mut b = Fixture::drafted(a.store.clone(), "summarizer", "financial-analyst");
        b.owner = a.owner.clone();
        released(&a);
        released(&b);
        let g = lead_goal(EXTRACTS);
        let Matched::Choice(fits) = find(&a.store, &owner(&a), &g, &[]).unwrap() else {
            panic!("both cover it: the owner chooses");
        };
        let names: Vec<&str> = fits.iter().map(|f| f.agent.as_str()).collect();
        assert_eq!(names, ["fin-analyst", "summarizer"]);
        assert!(fits.iter().all(|f| f.usable));

        // With one dismissed, the other is the only one that covers it, so it is picked.
        let Matched::Picked(fit) = find(&a.store, &owner(&a), &g, &["fin-analyst".into()]).unwrap()
        else {
            panic!("the summarizer is left");
        };
        assert_eq!(fit.agent, "summarizer");
    }

    #[test]
    fn a_release_waiting_for_sign_off_is_never_suggested() {
        let f = Fixture::new();
        let e = f.evaluated(|v: &mut Value| v["approvers"] = json!(["me"]), false);
        assert_eq!(
            f.release(&e.id, None).unwrap().state,
            ReleaseState::PendingApproval
        );
        let g = lead_goal(&format!("{EXTRACTS}. {FLAGS}."));
        assert_eq!(find(&f.store, &owner(&f), &g, &[]).unwrap(), Matched::None);
        f.approve("1.0.0");
        assert!(matches!(
            find(&f.store, &owner(&f), &g, &[]).unwrap(),
            Matched::Picked(_)
        ));
    }

    #[test]
    fn a_released_agent_fits_work_its_requirements_name_and_says_which_fit() {
        let f = Fixture::new();
        released(&f);
        let proven = proven(&f.store).unwrap();
        assert_eq!(proven.len(), 1);
        let goal = "Extract revenue and operating margin from our quarterly reports, \
                    and flag the risks they mention.";
        let fit = best(goal, &proven, &[]).expect("fin-analyst fits");
        assert_eq!(
            (fit.agent.as_str(), fit.version.as_str()),
            ("fin-analyst", "1.0.0")
        );
        let ids: Vec<&str> = fit.requirements.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["R1", "R2"]);
        assert!(fit.words.contains(&"revenue".to_owned()), "{:?}", fit.words);
        assert!(fit.why.contains("R1 (Extracts revenue"), "{}", fit.why);
        assert!(fit.why.contains("fin-analyst 1.0.0"), "{}", fit.why);

        // Dismissed, it isn't offered again.
        assert_eq!(best(goal, &proven, &["fin-analyst".into()]), None);
    }

    #[test]
    fn only_released_agents_are_proven() {
        let f = Fixture::new();
        assert!(proven(&f.store).unwrap().is_empty(), "a draft isn't proven");
        let e = f.evaluated(|v: &mut Value| v["approvers"] = json!(["me"]), false);
        f.release(&e.id, None).unwrap();
        assert!(
            proven(&f.store).unwrap().is_empty(),
            "a release waiting for sign-off isn't proven"
        );
        f.approve("1.0.0");
        assert_eq!(proven(&f.store).unwrap().len(), 1);
    }

    #[test]
    fn work_no_proven_agent_fits_gets_a_draft_prefilled_from_the_goal() {
        let f = Fixture::new();
        released(&f);
        let goal_text = "Triage flaky integration tests in our nightly builds.\n\
                         - Rerun each failing test three times\n\
                         - File an issue for tests that fail twice; link the failing logs";
        assert_eq!(best(goal_text, &proven(&f.store).unwrap(), &[]), None);
        assert_eq!(
            find(&f.store, &owner(&f), &lead_goal(goal_text), &[]).unwrap(),
            Matched::None
        );
        let mut catalog = Catalog::default();
        catalog.factory.insert("triage-flaky-integration".into());
        let draft = draft_suggestion(goal_text, &catalog);
        assert_eq!(draft.name, "triage-flaky-integration-2", "a free name");
        assert_eq!(draft.title, "Triage flaky integration");
        assert_eq!(
            draft.purpose,
            "Triage flaky integration tests in our nightly builds"
        );
        let texts: Vec<&str> = draft.requirements.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Triage flaky integration tests in our nightly builds",
                "Rerun each failing test three times",
                "File an issue for tests that fail twice",
                "link the failing logs",
            ]
        );
        assert_eq!(draft.requirements[3].id, "R4");

        let value = draft_blueprint(&draft, &BTreeSet::new());
        let bp = blueprint::from_value(&value).expect("a v1 blueprint");
        assert_eq!(bp.name, draft.name);
        assert_eq!(bp.capabilities.access, crate::llm::Access::ReadOnly);
        assert!(!bp.capabilities.delegate);
    }

    #[test]
    fn a_draft_keeps_every_clause_of_the_goal_and_the_numbers_it_says() {
        let goal_text = "Analyze 2026 quarterly reports. Use SQL. Write CSV.\n\
                         1. Report 100% coverage\n\
                         12) Keep 1.5 decimals\n\
                         2026 budgets come first";
        let draft = draft_suggestion(goal_text, &Catalog::default());
        assert_eq!(draft.purpose, "Analyze 2026 quarterly reports");
        let texts: Vec<&str> = draft.requirements.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Analyze 2026 quarterly reports",
                "Use SQL",
                "Write CSV",
                "Report 100% coverage",
                "Keep 1.5 decimals",
                "2026 budgets come first",
            ]
        );
    }

    #[test]
    fn a_goal_that_says_nothing_says_how_to_describe_the_work() {
        let e = goal("Do it for me.").unwrap_err().to_string();
        assert!(
            e.ends_with("describe the work in plain sentences of at most 500 characters each"),
            "{e}"
        );
    }
}
