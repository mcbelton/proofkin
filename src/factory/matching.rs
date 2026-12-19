//! Matching work the owner describes against the factory's proven agents (#3046, #3047): the
//! agents whose active release is released here, verified. An agent fits when requirements or
//! skills of its released blueprint share the goal's words; the best fit is the one that
//! shares the most, and why it fits names those requirements and skills. When none fits, the
//! goal becomes a [`DraftSuggestion`]: a name, a purpose and requirements, prefilled for a
//! draft the owner may create (see [`draft_blueprint`]). Matching reads the factory; it never
//! changes it, grants access, releases or deploys anything.

use std::collections::{BTreeSet, HashSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::factory::blueprint::{
    self, Blueprint, Catalog, MAX_PURPOSE, MAX_REQUIREMENT, MAX_TITLE, Requirement,
};
use crate::factory::release::{self, ReleaseState};
use crate::factory::store::{FactoryStore, Lifecycle};
use crate::llm::Provider;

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
pub struct Fit {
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
pub fn best(goal: &str, proven: &[Proven], dismissed: &[String]) -> Option<Fit> {
    proven
        .iter()
        .filter(|p| !dismissed.contains(&p.name))
        .filter_map(|p| fit(goal, p))
        .max_by(|a, b| a.score.cmp(&b.score).then_with(|| b.agent.cmp(&a.agent)))
}

/// How `proven` fits `goal`, if it does: at least one of its requirements shares two of the
/// goal's words (or all of a shorter one's), or one of its skills is named in the goal, and
/// what fits shares at least a fifth of the goal's words.
pub fn fit(goal: &str, proven: &Proven) -> Option<Fit> {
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
    let why = why(
        &proven.name,
        &proven.version,
        &requirements,
        &skills,
        &matched,
    );
    Some(Fit {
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

fn why(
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
        .filter(|c| words(c).len() >= 2)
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
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends = match c {
            '\n' | ';' => true,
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
    found
}

fn push_clause(found: &mut Vec<String>, clause: &str) {
    let trimmed = clause
        .trim()
        .trim_start_matches(|c: char| c == '-' || c == '*' || c == '•' || c.is_ascii_digit())
        .trim_start_matches([')', '.'])
        .trim();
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
    use crate::factory::release::tests::Fixture;
    use serde_json::json;

    /// A factory where fin-analyst 1.0.0 is released.
    fn released() -> Fixture {
        let f = Fixture::new();
        let e = f.evaluated(|v: &mut Value| v["approvers"] = json!(["me"]), false);
        f.release(&e.id, None).unwrap();
        f.approve("1.0.0");
        f
    }

    #[test]
    fn a_released_agent_fits_work_its_requirements_name_and_says_which_fit() {
        let f = released();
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
        let f = released();
        let proven = proven(&f.store).unwrap();
        let goal = "Triage flaky integration tests in our nightly builds.\n\
                    - Rerun each failing test three times\n\
                    - File an issue for tests that fail twice; link the failing logs";
        assert_eq!(best(goal, &proven, &[]), None);
        let mut catalog = Catalog::default();
        catalog.factory.insert("triage-flaky-integration".into());
        let draft = draft_suggestion(goal, &catalog);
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
}
