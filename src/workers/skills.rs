//! The skills of its owner's that a digital worker follows in its tasks. Its profile keeps only
//! their names: each task reads the skills as its owner has them then, and follows those whose
//! sharing reaches the peer that asked for it, who could have the model repeat them.

use anyhow::{Context, Result, bail};
use iroh::EndpointId;

use crate::knowledge::scope::Scope;
use crate::plan::SquadStore;
use crate::profile::Profile;
use crate::skills::Skills;
use crate::trust::Own;

/// The skills picked for a worker, by name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WorkerSkills {
    /// Those its tasks follow, each for the requesters its sharing reaches.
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

/// Who asked for a worker's task, as its owner's skills' sharing sees them.
struct Requester {
    /// Its name on the owner's allowlist, which the sharing names peers by; None when it isn't
    /// there, whatever the worker calls it.
    name: Option<String>,
    /// The owner's own (see [`crate::trust::TrustStore::owns`]).
    own: bool,
    squads: SquadStore,
}

impl Requester {
    /// Peer `id`, by the allowlist and squads of `owner`, whose digital worker `worker` is. One
    /// that isn't on the owner's allowlist goes by the worker's, only for whether it is the
    /// owner's own.
    fn of(owner: &Profile, worker: &Profile, id: &EndpointId) -> Result<Self> {
        let squads = SquadStore::load(&owner.squads_path())?;
        if owner.identity()?.public() == *id {
            return Ok(Self {
                name: None,
                own: true,
                squads,
            });
        }
        let trust = owner.trust()?;
        let own = Own::now(worker);
        let (name, own) = match trust.get(id) {
            Some(peer) => (Some(peer.name.clone()), trust.owns(&own, id)),
            None => (None, worker.trust()?.owns(&own, id)),
        };
        Ok(Self { name, own, squads })
    }

    fn reached_by(&self, scope: &Scope) -> bool {
        let Some(name) = &self.name else {
            return *scope == Scope::Any || (self.own && *scope != Scope::Private);
        };
        scope.takes(name, self.own, |squad| {
            self.squads.is_any(squad)
                || self
                    .squads
                    .get(squad)
                    .is_some_and(|s| s.members.iter().any(|m| m == name))
        })
    }
}

/// The skills a worker has for one task, by name.
#[derive(Default)]
struct ForTask {
    follows: Vec<String>,
    /// Those whose sharing doesn't reach its requester.
    left_out: Vec<String>,
}

/// The skills `profile` has for a task from `requester` (None: its own user), with its owner's
/// skills; None for one that isn't a digital worker or has none. Its profile is read again, so
/// an edit holds from the next task. Fails when it can't tell whether a skill's sharing reaches
/// the requester.
fn for_task(
    profile: &Profile,
    requester: Option<&EndpointId>,
) -> Result<Option<(Skills, ForTask)>> {
    if profile.config.owner.is_none() {
        return Ok(None);
    }
    let worker = profile.reload()?;
    if worker.config.skills.is_empty() {
        return Ok(None);
    }
    let owner = worker.account_profile()?;
    let skills = owner.skills();
    let mut task = ForTask::default();
    // Read only for a skill that doesn't go to everyone.
    let mut asker = None;
    for name in &worker.config.skills {
        let which = || format!("this digital worker's skill '{name}'");
        if !has(&skills, name).with_context(which)? {
            continue;
        }
        let scope = skills
            .sharing(name)
            .with_context(which)?
            .map_or(Scope::Any, |sharing| sharing.scope);
        let reached = match requester {
            Some(id) if scope != Scope::Any => {
                let asker = match &mut asker {
                    Some(asker) => asker,
                    none => none.insert(Requester::of(&owner, &worker, id).with_context(which)?),
                };
                asker.reached_by(&scope)
            }
            _ => true,
        };
        if reached {
            task.follows.push(name.clone());
        } else {
            task.left_out.push(name.clone());
        }
    }
    Ok(Some((skills, task)))
}

/// The text of the skills `profile` follows in a task from `requester` (None: its own user), as
/// its owner has them now: those whose sharing reaches the requester. None for one that isn't a
/// digital worker, or when it follows none.
pub fn instructions(profile: &Profile, requester: Option<&EndpointId>) -> Result<Option<String>> {
    let Some((skills, task)) = for_task(profile, requester)? else {
        return Ok(None);
    };
    let text = skills.instructions(&task.follows)?;
    Ok(Some(text).filter(|text| !text.is_empty()))
}

/// The skills [`instructions`] leaves out of a task from `requester`, by name.
pub fn skills_left_out(profile: &Profile, requester: Option<&EndpointId>) -> Result<Vec<String>> {
    Ok(for_task(profile, requester)?.map_or_else(Vec::new, |(_, task)| task.left_out))
}
