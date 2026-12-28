//! The skills of its owner's that a digital worker follows in every task. Its profile keeps only
//! their names: each task reads the skills as its owner has them then.

use anyhow::{Context, Result, bail};

use crate::knowledge::scope::Scope;
use crate::profile::Profile;
use crate::skills::Skills;

/// The skills picked for a worker, by name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WorkerSkills {
    /// Those its tasks follow.
    pub has: Vec<String>,
    /// Those its owner has deleted, or made private, since: its tasks run without them.
    pub gone: Vec<String>,
}

/// Whether `skills`, a worker's owner's, have `name` for a worker. A private one goes into no
/// step's prompt, so into no worker's either.
fn has(skills: &Skills, name: &str) -> Result<bool> {
    Ok(skills.has(name)? && !private(skills, name)?)
}

fn private(skills: &Skills, name: &str) -> Result<bool> {
    let sharing = skills.sharing(name)?;
    Ok(sharing.is_some_and(|sharing| sharing.scope == Scope::Private))
}

/// The skills `names` picks of `owner`'s, each once.
pub(super) fn given(owner: &Profile, names: &[String]) -> Result<Vec<String>> {
    let skills = owner.skills();
    let mut given: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if !skills.has(name)? {
            bail!("you have no skill '{name}'");
        }
        if private(&skills, name)? {
            bail!("your skill '{name}' is private: change its sharing to give it to a worker");
        }
        if !given.iter().any(|g| g == name) {
            given.push(name.to_owned());
        }
    }
    Ok(given)
}

/// The skills `worker` was given, of its owner's `skills`. One that can't be read now isn't gone:
/// the worker's tasks fail, naming it.
pub fn skills_of(skills: &Skills, worker: &Profile) -> WorkerSkills {
    let (has, gone) = worker
        .config
        .skills
        .iter()
        .cloned()
        .partition(|name| has(skills, name).unwrap_or(true));
    WorkerSkills { has, gone }
}

/// The text of the skills `profile` follows in every task, as its owner has them now; none for
/// one that isn't a digital worker or has none. Its profile is read again, so an edit holds from
/// the next task.
pub fn instructions(profile: &Profile) -> Result<Option<String>> {
    if profile.config.owner.is_none() {
        return Ok(None);
    }
    let worker = profile.reload()?;
    if worker.config.skills.is_empty() {
        return Ok(None);
    }
    let skills = worker.account_profile()?.skills();
    let mut names = Vec::new();
    for name in &worker.config.skills {
        if has(&skills, name).with_context(|| format!("this digital worker's skill '{name}'"))? {
            names.push(name.clone());
        }
    }
    let text = skills.instructions(&names)?;
    Ok(Some(text).filter(|text| !text.is_empty()))
}
