//! The upgrades of the other agents on the boss's machine to the version it released (#4742).
//! They are kept apart from the release's stages, which don't wait for them: a busy, away or
//! held agent follows days later, while the next release may already be under way.

use super::*;
use crate::upgrade::deploys;

/// How long an ask may go unanswered before the agent is asked again.
const ANSWER: u64 = 60_000;

/// How many requests in a row an agent may leave unanswered before it is asked less often, and
/// how long the boss waits then.
const MISSES: u32 = 3;
const MISSED: u64 = 60 * 60 * 1000;

/// How long after an agent refused it is asked again.
const REFUSED: u64 = 6 * 60 * 60 * 1000;

const OFF: &str = "automatic releases are off, so the boss doesn't ask it";

/// An agent on the boss's machine, as the boss sees it now.
#[derive(Clone)]
pub(crate) struct Seen {
    pub id: String,
    pub name: String,
    /// None while it is away, or if it doesn't say.
    pub version: Option<Version>,
    pub stands: Stands,
}

/// What an agent on an older version does about the boss's version, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stands {
    /// Nothing keeps the boss from asking it.
    Free,
    Away(String),
    /// Asked, it upgrades once it is idle.
    Busy(String),
    /// Its settings or a plan keep it from being asked.
    OnHold(String),
    Refused {
        why: String,
        at_ms: u64,
    },
    Upgrading(String),
    /// Another process upgrades its install, as it answered: it may be asked again soon.
    TryAgain,
}

/// Why an agent refused, and when.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Refusal {
    why: String,
    at_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Now {
    NotAsked,
    Away,
    Busy,
    OnHold,
    Upgrading,
    Upgraded,
}

impl Now {
    fn label(self) -> &'static str {
        match self {
            Self::NotAsked => "not asked yet",
            Self::Away => "away",
            Self::Busy => "busy",
            Self::OnHold => "on hold",
            Self::Upgrading => "upgrading",
            Self::Upgraded => "upgraded",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Upgrade {
    id: String,
    name: String,
    now: Now,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    /// Saved before the boss asks it, so that a restart doesn't ask it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked_ms: Option<u64>,
    /// How many requests in a row it hasn't answered.
    #[serde(default, skip_serializing_if = "none_missed")]
    missed: u32,
    /// Its answer to the last request: the boss's own feed keeps only the latest entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<Refusal>,
}

fn none_missed(missed: &u32) -> bool {
    *missed == 0
}

impl Upgrade {
    fn set(&mut self, now: Now, why: Option<String>) {
        self.now = now;
        self.why = why;
    }
}

/// The agents to upgrade to the last released version. The next release replaces them.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(in crate::repo_lessons) struct Agents {
    version: String,
    began_ms: u64,
    list: Vec<Upgrade>,
}

impl Agents {
    pub(super) fn behind(&self) -> bool {
        self.list.iter().any(|agent| agent.now != Now::Upgraded)
    }

    pub(super) fn card(&self) -> Value {
        let list: Vec<_> = self
            .list
            .iter()
            .map(|agent| json!({"name":agent.name, "state":agent.now, "why":agent.why}))
            .collect();
        json!({"version":self.version, "list":list})
    }

    /// Each agent with its upgrade. None when the machine has no other agent.
    pub(super) fn line(&self) -> Option<String> {
        let each: Vec<_> = self
            .list
            .iter()
            .map(|agent| {
                let why = agent.why.as_ref();
                let why = why.map_or_else(String::new, |why| format!(" ({why})"));
                format!("{} {}{why}", agent.name, agent.now.label())
            })
            .collect();
        (!each.is_empty()).then(|| {
            format!(
                "agents on this machine, to v{}: {}",
                self.version,
                each.join("; ")
            )
        })
    }

    /// Takes in what the boss sees now, and returns the agents to ask. `barred` is why none
    /// may be. An agent that left the machine or the allowlist is dropped, and one that has
    /// upgraded is done, whatever it runs later.
    fn observe(&mut self, seen: Vec<Seen>, barred: Option<&str>, now_ms: u64) -> Vec<String> {
        let wanted: Option<Version> = self.version.parse().ok();
        let mut due = Vec::new();
        let mut list = Vec::new();
        for seen in seen {
            let known = self.list.iter().find(|agent| agent.id == seen.id);
            let mut agent = known.cloned().unwrap_or_else(|| Upgrade {
                id: seen.id.clone(),
                name: String::new(),
                now: Now::NotAsked,
                why: None,
                asked_ms: None,
                missed: 0,
                refused: None,
            });
            agent.name = seen.name;
            if agent.now == Now::Upgraded || seen.version.is_some_and(|v| Some(v) >= wanted) {
                agent.set(Now::Upgraded, None);
                (agent.missed, agent.refused) = (0, None);
                list.push(agent);
                continue;
            }
            let since = |at: u64| now_ms.saturating_sub(at);
            let mut ask = false;
            if !matches!(seen.stands, Stands::Free | Stands::OnHold(_)) {
                agent.missed = 0;
            }
            let asked = agent.asked_ms.unwrap_or(0);
            let stands = match (seen.stands, &agent.refused) {
                (Stands::Free, Some(refused)) if refused.at_ms >= asked => Stands::Refused {
                    why: refused.why.clone(),
                    at_ms: refused.at_ms,
                },
                (stands, _) => stands,
            };
            match stands {
                Stands::Away(why) => agent.set(Now::Away, Some(why)),
                Stands::Busy(why) => agent.set(Now::Busy, Some(why)),
                Stands::OnHold(why) => agent.set(Now::OnHold, Some(why)),
                Stands::Upgrading(why) => agent.set(Now::Upgrading, Some(why)),
                Stands::Refused { why, at_ms } => {
                    let at_ms = at_ms.max(asked);
                    ask = since(at_ms) >= REFUSED;
                    agent.set(Now::OnHold, Some(why.clone()));
                    agent.refused = Some(Refusal { why, at_ms });
                }
                Stands::Free | Stands::TryAgain
                    if agent.asked_ms.is_some_and(|at| since(at) < ANSWER) =>
                {
                    let why = "asked, and hasn't answered yet".to_owned();
                    agent.set(Now::Upgrading, Some(why));
                }
                Stands::Free if agent.missed >= MISSES && since(asked) < MISSED => {
                    let why = format!(
                        "it didn't answer {} requests, so the boss asks it again an hour after \
                         the last",
                        agent.missed
                    );
                    agent.set(Now::OnHold, Some(why));
                }
                Stands::Free | Stands::TryAgain => {
                    ask = true;
                    // Why the last ask wasn't allowed stays until one is.
                    if agent.now != Now::NotAsked || barred.is_some() {
                        agent.set(Now::NotAsked, None);
                    }
                    if let Some(why) = barred {
                        agent.why = Some(why.to_owned());
                    } else if agent.why.as_deref() == Some(OFF) {
                        agent.why = None;
                    }
                }
            }
            if ask && barred.is_none() {
                due.push(agent.id.clone());
            }
            list.push(agent);
        }
        list.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.list = list;
        due
    }
}

/// The boss runs `version`: its machine's other agents are to follow. Again for the same
/// release, it changes nothing.
pub(super) fn begin(profile: &Profile, repo: &Repo, version: &str, boss: &dyn Boss) -> Result<()> {
    let begun = |kept: &Option<Agents>| kept.as_ref().is_some_and(|a| a.version == version);
    if begun(&Store::read(&profile.dir, repo)?.release_agents) {
        return Ok(());
    }
    let mut agents = Agents {
        version: version.to_owned(),
        began_ms: now_ms(),
        list: Vec::new(),
    };
    let seen = boss.machine_agents(version.parse()?, agents.began_ms, &[]);
    agents.observe(seen, None, agents.began_ms);
    Store::update(&profile.dir, repo, |store| {
        if !begun(&store.release_agents) {
            store.release_agents = Some(agents);
        }
    })
}

/// Notes how each agent's upgrade stands, also while automatic releases are off, and returns
/// those to [`ask`].
pub(crate) fn refresh(profile: &Profile, repo: &Repo, boss: &dyn Boss) -> Result<Vec<String>> {
    let store = Store::read(&profile.dir, repo)?;
    let Some(before) = store.release_agents else {
        return Ok(Vec::new());
    };
    let wanted: Version = before.version.parse()?;
    let barred = if store.release_auto.enabled {
        no_version(profile, repo, boss, wanted)
    } else {
        Some(OFF.to_owned())
    };
    let mut agents = before.clone();
    let tracked: Vec<_> = before.list.iter().map(|agent| agent.id.as_str()).collect();
    let seen = boss.machine_agents(wanted, before.began_ms, &tracked);
    let due = agents.observe(seen, barred.as_deref(), now_ms());
    if agents != before {
        Store::update(&profile.dir, repo, |store| {
            if store.release_agents.as_ref() == Some(&before) {
                store.release_agents = Some(agents);
            }
        })?;
    }
    Ok(due)
}

/// Why the boss has no version to ask for. It can only ask for the one it runs itself: the `wanted`
/// one, or a newer one that its owner installed, or that the next release deployed. That one has
/// to pass its check first, as the boss may still go back from it.
fn no_version(profile: &Profile, repo: &Repo, boss: &dyn Boss, wanted: Version) -> Option<String> {
    let checked = boss.running(repo).and_then(|running| {
        ensure!(
            running >= wanted,
            "the boss runs v{running} now, not v{wanted}"
        );
        ensure!(
            !deploys::unchecked(profile, running)?,
            "the boss still has to check v{running}, which it runs now"
        );
        Ok(())
    });
    checked.err().map(|error| format!("{error:#}"))
}

/// Asks each of the `due` agents to upgrade, as the boss asks any peer: it installs the version
/// once it is idle. The permission to release is read again before each. False once it is gone,
/// and then no further one is asked.
pub(crate) async fn ask<G: GitHub>(
    profile: &Profile,
    repo: &Repo,
    github: Result<&G, &anyhow::Error>,
    boss: &dyn Boss,
    due: &[String],
) -> Result<bool> {
    for (at, id) in due.iter().enumerate() {
        match reserve(profile, repo, github, boss, id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                mark(profile, repo, &due[at..], Now::NotAsked, &error)?;
                return Ok(false);
            }
        }
        if let Err(error) = boss.upgrade_agent(id) {
            mark(profile, repo, std::slice::from_ref(id), Now::OnHold, &error)?;
        }
    }
    Ok(true)
}

/// Checks that the boss may still ask, and saves that it asks `id`. False when `id` is no
/// longer one to ask.
async fn reserve<G: GitHub>(
    profile: &Profile,
    repo: &Repo,
    github: Result<&G, &anyhow::Error>,
    boss: &dyn Boss,
    id: &str,
) -> Result<bool> {
    let github = github.map_err(|error| anyhow::anyhow!("{error:#}"))?;
    let gate = super::super::release_auto::check_repo(profile, repo)?;
    gate.confirm(github, &repo.slug).await?;
    Store::update(&profile.dir, repo, |store| {
        ensure!(store.release_auto.enabled, OFF);
        gate.check_kept(&repo.slug, store.release_permission.is_some())?;
        let Some(agents) = &mut store.release_agents else {
            return Ok(false);
        };
        if let Some(why) = no_version(profile, repo, boss, agents.version.parse()?) {
            bail!(why);
        }
        let agent = agents.list.iter_mut().find(|agent| agent.id == id);
        let Some(agent) = agent.filter(|agent| agent.now != Now::Upgraded) else {
            return Ok(false);
        };
        agent.asked_ms = Some(now_ms());
        agent.missed += 1;
        agent.set(
            Now::Upgrading,
            Some("asked, and hasn't answered yet".to_owned()),
        );
        Ok(true)
    })?
}

fn mark(
    profile: &Profile,
    repo: &Repo,
    ids: &[String],
    now: Now,
    error: &anyhow::Error,
) -> Result<()> {
    let why = crate::redact::redact(&format!("{error:#}")).0;
    Store::update(&profile.dir, repo, |store| {
        for agent in store.release_agents.iter_mut().flat_map(|a| &mut a.list) {
            if ids.contains(&agent.id) {
                agent.set(now, Some(why.clone()));
            }
        }
    })
}
