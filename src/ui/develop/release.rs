//! The lead's release tools: a batch's release, as the owner's runbook has it. The lead
//! saves the notes since the last release (`release_notes`), runs the version bump's plan
//! from the release playbook (`release_bump`: the notes and version for the owner's sign-off,
//! then the bump's pull request), publishes the release once the bump merged with main's CI
//! green and the UX check passed on it (`release_publish`: tags the merge commit, waits for
//! `release.yml` and publishes the notes as the latest release) and upgrades the peers
//! (`upgrade_peers`, through the peer upgrade), keeping the batch's live checks until they run
//! the release (see [`after`]).
//!
//! Each always asks the owner first, even in a session that lets the lead act on its own.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    Change, Done, LEAD, Origin, VIA, after, follow, now, plan_summary, record, repo_arg, text_arg,
};
use crate::develop::EventKind;
use crate::plan::Plan;
use crate::release_publish::{self, Gate, GitHub};
use crate::tracker::{Api, Reply};
use crate::ui::Shared;
use crate::upgrade::Version;

/// The release tools, in the order a release uses them.
pub(super) const TOOLS: [&str; 4] = [
    "release_notes",
    "release_bump",
    "release_publish",
    "upgrade_peers",
];
/// The knowledge topic the notes are saved as, which the release playbook reads.
const TOPIC: &str = "release-changes";
/// How long the workflows a release's tag starts may take, as `proofkin release publish`'s.
const WAIT: Duration = Duration::from_secs(90 * 60);
/// How long the live checks wait for the peers to run the release.
const UPGRADE_WAIT: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_NOTES: usize = 100_000;
const MAX_PEERS: usize = 20;

/// The releases being published.
#[derive(Default)]
pub(in crate::ui) struct Releases {
    /// The repositories (lowercase `owner/repo`) a release is being published in now.
    publishing: Mutex<HashSet<String>>,
    /// How long a release's workflows may take, instead of [`WAIT`] (tests set a short one).
    pub(super) wait: OnceLock<Duration>,
    /// How often they are read, instead of [`release_publish::POLL`].
    pub(super) poll: OnceLock<Duration>,
}

/// A change a release tool makes.
#[derive(Debug, Clone)]
pub(super) enum Release {
    /// The changes merged since the last release, saved as knowledge `topic`.
    Notes {
        repo: Option<String>,
        since: Option<String>,
        topic: String,
    },
    /// The release playbook's plan, filled in with `vars`.
    Bump {
        vars: BTreeMap<String, String>,
        plan: String,
    },
    /// The release tagged, built and published as the latest.
    Publish {
        /// `vX.Y.Z`.
        version: String,
        notes: String,
        sha: Option<String>,
        repo: Option<String>,
    },
    /// `peers` asked to upgrade to `version` (`X.Y.Z`); the live checks `checks` run once
    /// they run it.
    Upgrade {
        version: String,
        peers: Vec<String>,
        checks: String,
    },
}

/// An optional text argument, trimmed.
fn optional<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

impl Release {
    /// Release tool `tool`'s call with `args`, refused when they don't fit.
    pub(super) fn parse(tool: &str, args: &Value) -> Result<Self> {
        match tool {
            "release_notes" => {
                let since = optional(args, "since").map(str::to_owned);
                if since
                    .as_deref()
                    .is_some_and(|s| s.len() > 100 || s.contains(char::is_whitespace))
                {
                    bail!("give since as the last release's tag, as in v1.2.0");
                }
                let topic = optional(args, "topic").unwrap_or(TOPIC).to_owned();
                crate::profile::validate_name(&topic).map_err(|_| {
                    anyhow!("give the topic as a knowledge topic's name, as in {TOPIC}")
                })?;
                crate::knowledge::check_writable(&topic)?;
                Ok(Self::Notes {
                    repo: repo_arg(args)?.map(str::to_owned),
                    since,
                    topic,
                })
            }
            "release_bump" => {
                let mut vars = BTreeMap::new();
                for name in ["peer", "folder"] {
                    vars.insert(name.to_owned(), text_arg(args, name)?);
                }
                for name in ["build", "approver", "list"] {
                    if let Some(value) = optional(args, name) {
                        vars.insert(name.to_owned(), value.to_owned());
                    }
                }
                let plan = crate::playbooks::render("release", &vars)
                    .map_err(|e| anyhow!("the release playbook can't be filled in: {e:#}"))?;
                Ok(Self::Bump { vars, plan })
            }
            "release_publish" => {
                let given = text_arg(args, "version")?;
                let version = if given.starts_with('v') {
                    given
                } else {
                    format!("v{given}")
                };
                release_publish::version(&version)?;
                let notes = text_arg(args, "notes")?;
                if notes.chars().count() > MAX_NOTES {
                    bail!("the notes have more than {MAX_NOTES} characters: make them shorter");
                }
                let sha = optional(args, "sha")
                    .map(release_publish::commit_id)
                    .transpose()?;
                Ok(Self::Publish {
                    version,
                    notes,
                    sha,
                    repo: repo_arg(args)?.map(str::to_owned),
                })
            }
            "upgrade_peers" => {
                let version: Version = text_arg(args, "version")?
                    .parse()
                    .map_err(|_| anyhow!("give the version as in 1.3.0"))?;
                let given = args
                    .get("peers")
                    .and_then(Value::as_array)
                    .context("give the peers as a list of their names")?;
                let mut peers: Vec<String> = Vec::new();
                for peer in given {
                    let name = peer
                        .as_str()
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .context("give each peer as its name")?;
                    if !peers.iter().any(|p| p == name) {
                        peers.push(name.to_owned());
                    }
                }
                if peers.is_empty() || peers.len() > MAX_PEERS {
                    bail!("give from 1 to {MAX_PEERS} peers to upgrade");
                }
                let checks = text_arg(args, "checks")?;
                let plan = Plan::parse(&checks)
                    .map_err(|e| anyhow!("the live checks don't parse: {e:#}"))?;
                if plan.claims.is_empty() {
                    bail!(
                        "the live checks prove no claims: write a claim for each thing the \
                         batch's issues promise (claim: ID text) and steps that prove it on \
                         the peers (claims=ID)"
                    );
                }
                Ok(Self::Upgrade {
                    version: version.to_string(),
                    peers,
                    checks,
                })
            }
            other => bail!("{other} isn't a release tool"),
        }
    }

    /// Its tool's name.
    pub(super) fn tool(&self) -> &'static str {
        match self {
            Self::Notes { .. } => "release_notes",
            Self::Bump { .. } => "release_bump",
            Self::Publish { .. } => "release_publish",
            Self::Upgrade { .. } => "upgrade_peers",
        }
    }

    /// The plan it runs, which is checked before the owner is asked.
    pub(super) fn plan(&self) -> Option<&str> {
        match self {
            Self::Bump { plan, .. } => Some(plan),
            Self::Upgrade { checks, .. } => Some(checks),
            Self::Notes { .. } | Self::Publish { .. } => None,
        }
    }

    /// What it does, in plain words, after "I'd like to".
    pub(super) fn summary(&self) -> String {
        let repo = |repo: &Option<String>| {
            repo.clone()
                .unwrap_or_else(|| "the tracker's repository".to_owned())
        };
        match self {
            Self::Notes {
                repo: r,
                since,
                topic,
            } => format!(
                "save the changes merged into {} since {} as knowledge {topic}, for the \
                 release notes",
                repo(r),
                since.as_deref().unwrap_or("the last release")
            ),
            Self::Bump { vars, .. } => format!(
                "run the release plan on @{}:{}: the notes and version for your sign-off, then \
                 the version bump's pull request",
                vars["peer"], vars["folder"]
            ),
            Self::Publish {
                version,
                sha,
                repo: r,
                ..
            } => {
                let commit = sha.as_deref().map_or_else(
                    || "the default branch's head".to_owned(),
                    |sha| format!("commit {sha}"),
                );
                format!(
                    "publish release {version} of {}: tag {commit}, wait for its release \
                     workflow and publish the notes as the latest release",
                    repo(r)
                )
            }
            Self::Upgrade {
                version,
                peers,
                checks,
            } => format!(
                "ask {} to upgrade to v{version}, then {} as the release's live checks",
                after::names(peers),
                plan_summary(checks)
            ),
        }
    }

    /// Refuses it before the owner is asked when it couldn't be made: the repository isn't
    /// one this agent may read, or a peer can't be upgraded.
    pub(super) async fn check(&self, s: &Shared) -> Result<()> {
        match self {
            Self::Notes { repo, .. } | Self::Publish { repo, .. } => {
                let profile = s.profile_now();
                let github = s.develop.github();
                github.releases(&profile, repo.as_deref()).await?;
                Ok(())
            }
            Self::Upgrade { version, peers, .. } => peers_behind(s, version, peers).map(|_| ()),
            Self::Bump { .. } => Ok(()),
        }
    }
}

/// The peers of `peers` that don't run `version` yet, once each is connected, on the
/// allowlist and lets this agent upgrade it, and this agent runs `version`.
fn peers_behind(s: &Shared, version: &str, peers: &[String]) -> Result<Vec<String>> {
    let wanted: Version = version.parse()?;
    if s.agent.version().parse::<Version>().ok() != Some(wanted) {
        bail!(
            "this agent runs v{}, and peers upgrade to the release it runs: upgrade it to \
             v{version} first (proofkin --upgrade) and restart it",
            s.agent.version()
        );
    }
    let connected = s.agent.peers();
    let trusted = s.agent.trusted();
    let mut problems = Vec::new();
    let mut behind = Vec::new();
    for name in peers {
        let Some(peer) = connected.iter().find(|p| &p.name == name) else {
            problems.push(match trusted.get_by_name(name) {
                Some(_) => format!("{name} is not connected"),
                None => format!("{name} isn't on this agent's allowlist"),
            });
            continue;
        };
        if trusted.get(&peer.id).is_none() {
            problems.push(format!("{name} isn't on this agent's allowlist"));
            continue;
        }
        let running = peer
            .version
            .as_deref()
            .and_then(|v| v.parse::<Version>().ok());
        match running {
            Some(running) if running >= wanted => continue,
            Some(_) => {}
            None => {
                problems.push(format!("{name} hasn't said which release it runs"));
                continue;
            }
        }
        if !s.agent.peer_can_upgrade(peer.id) {
            problems.push(format!(
                "{name} doesn't let this agent upgrade it: on {name}, run `proofkin peers \
                 upgrades {} on`",
                s.agent.name()
            ));
            continue;
        }
        behind.push(name.clone());
    }
    if !problems.is_empty() {
        bail!(
            "these peers can't be upgraded; leave them out or fix this, then call the tool \
             again:\n- {}",
            problems.join("\n- ")
        );
    }
    Ok(behind)
}

/// Makes `release` for the session `origin`: the task it started, if any, and what came of
/// it. A release being published finishes later, and says so then.
pub(super) async fn carry_out(
    s: &Arc<Shared>,
    origin: &Origin,
    release: &Release,
    arguments: &Value,
) -> (Option<u64>, Result<Done>) {
    match release {
        Release::Notes { repo, since, topic } => (
            None,
            notes(s, repo.as_deref(), since.as_deref(), topic).await,
        ),
        Release::Bump { plan, .. } => {
            s.agent.settle_peers().await;
            let session = Some(origin.session.as_str());
            match crate::ui::start_plan_for(s, plan.clone(), Some(VIA), session).await {
                Ok(started) => {
                    let done = Done {
                        text: format!(
                            "ran the release plan as plan {} (run {}): its sign-off step asks \
                             you to accept the notes and the version",
                            started.plan, started.run
                        ),
                        result: json!({
                            "plan": started.plan,
                            "run": started.run,
                            "steps": started.steps,
                        }),
                    };
                    (Some(started.plan), Ok(done))
                }
                Err(e) => (None, Err(anyhow!(e))),
            }
        }
        Release::Publish { .. } => (None, publish(s, origin, release, arguments).await),
        Release::Upgrade {
            version,
            peers,
            checks,
        } => (None, upgrade(s, origin, version, peers, checks)),
    }
}

/// [`GitHub`] as the GraphQL API the release notes read.
struct AsApi<'a>(&'a dyn GitHub);

#[async_trait]
impl Api for AsApi<'_> {
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
        self.0.graphql(query, variables).await
    }
}

/// Saves the changes merged into `repo` since `since` (else the last release) as
/// knowledge `topic`.
async fn notes(s: &Shared, repo: Option<&str>, since: Option<&str>, topic: &str) -> Result<Done> {
    let profile = s.profile_now();
    let (api, repo) = s.develop.github().releases(&profile, repo).await?;
    let notes = crate::release_notes::notes(&AsApi(api.as_ref()), &repo.slug, since).await?;
    let markdown = notes.markdown();
    let source = format!(
        "{LEAD}: the changes merged into {} since {}",
        notes.repo, notes.since
    );
    profile
        .knowledge()
        .write(topic, &markdown, &source)
        .with_context(|| format!("couldn't save knowledge {topic}"))?;
    let count: usize = notes.groups.iter().map(|g| g.pull_requests.len()).sum();
    Ok(Done {
        text: format!(
            "saved the {count} pull request{} merged into {} since {} as knowledge {topic}",
            if count == 1 { "" } else { "s" },
            notes.repo,
            notes.since
        ),
        result: json!({
            "topic": topic,
            "repo": notes.repo,
            "since": notes.since,
            "pull_requests": count,
            "notes": markdown,
        }),
    })
}

/// Starts publishing `release` in the background: its progress goes to the activity, and
/// its end to the activity, the audit and the session.
async fn publish(
    s: &Arc<Shared>,
    origin: &Origin,
    release: &Release,
    arguments: &Value,
) -> Result<Done> {
    let Release::Publish {
        version,
        notes,
        sha,
        repo,
    } = release
    else {
        bail!("not a release to publish");
    };
    let profile = s.profile_now();
    let github = s.develop.github();
    let (api, target) = github.releases(&profile, repo.as_deref()).await?;
    let slug = target.slug.clone();
    let key = slug.to_ascii_lowercase();
    if !s
        .develop
        .release
        .publishing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        bail!("a release of {slug} is being published already: wait until you hear how it went");
    }
    let request = release_publish::Publish {
        version: version.clone(),
        notes: notes.clone(),
        sha: sha.clone(),
        wait: *s.develop.release.wait.get().unwrap_or(&WAIT),
        poll: *s
            .develop
            .release
            .poll
            .get()
            .unwrap_or(&release_publish::POLL),
    };
    let (shared, origin, release, arguments) = (
        s.clone(),
        origin.clone(),
        release.clone(),
        arguments.clone(),
    );
    let tag = version.clone();
    tokio::spawn(async move {
        let repo = target.slug;
        let prefix = format!("{LEAD}: release {tag} of {repo}");
        let mut progress = |line: String| shared.system("info", format!("{prefix}: {line}"));
        let published = match Gate::find(&profile, &target.host, &repo) {
            Ok(gate) => {
                release_publish::publish(api.as_ref(), &gate, &repo, &request, &mut progress).await
            }
            Err(error) => Err(error),
        };
        shared
            .develop
            .release
            .publishing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        finished(
            &shared, &origin, &release, &arguments, &tag, &repo, published,
        );
    });
    Ok(Done {
        text: format!(
            "began publishing {version} of {slug}: it tags the commit, waits for its release \
             workflow and publishes the notes as the latest release; you'll hear how it went"
        ),
        result: json!({ "repo": slug, "tag": version, "publishing": true }),
    })
}

/// Records how publishing `release` went, and tells its session.
fn finished(
    s: &Arc<Shared>,
    origin: &Origin,
    release: &Release,
    arguments: &Value,
    tag: &str,
    repo: &str,
    published: Result<release_publish::Published>,
) {
    let (kind, text, outcome) = match published {
        Ok(p) => {
            let checked = match p.checked {
                Some(n) => format!(
                    "{n} asset{} matching {}",
                    if n == 1 { "" } else { "s" },
                    release_publish::SUMS
                ),
                None => format!("no {} to check its assets against", release_publish::SUMS),
            };
            let short: String = p.commit.chars().take(7).collect();
            let text = format!(
                "Release {} of {} is published as the latest release: {} (commit {short}, \
                 {checked}). Upgrade the peers next with upgrade_peers, with the batch's live \
                 checks.",
                p.tag, p.repo, p.url
            );
            let done = Done {
                text: format!(
                    "published {} as the latest release of {}: {} ({checked})",
                    p.title, p.repo, p.url
                ),
                result: json!(p),
            };
            (EventKind::ReleasePublished, text, Ok(done))
        }
        Err(e) => {
            let why = crate::redact::redact(&format!("{e:#}")).0;
            let text = format!("Release {tag} of {repo} wasn't published: {why}");
            (EventKind::ReleaseNotPublished, text, Err(anyhow!("{why}")))
        }
    };
    record(
        s,
        origin,
        &Change::Release(release.clone()),
        arguments,
        None,
        &outcome,
    );
    follow::happened(s, std::slice::from_ref(&origin.session), kind, &text, None);
}

/// Asks `peers` that don't run `version` to upgrade to it, and keeps the live checks
/// `checks` until they all run it.
fn upgrade(
    s: &Arc<Shared>,
    origin: &Origin,
    version: &str,
    peers: &[String],
    checks: &str,
) -> Result<Done> {
    let behind = peers_behind(s, version, peers)?;
    let mut asked = Vec::new();
    let mut failed = Vec::new();
    for name in &behind {
        match s.agent.request_peer_upgrade(name) {
            Ok(()) => asked.push(name.clone()),
            Err(e) => failed.push(format!("{name}: {e:#}")),
        }
    }
    if !failed.is_empty() {
        let asked = if asked.is_empty() {
            String::new()
        } else {
            format!("asked {} to upgrade, but ", after::names(&asked))
        };
        bail!(
            "{asked}these peers couldn't be asked: {}. The live checks weren't kept: call \
             upgrade_peers again (peers that run v{version} already aren't asked again)",
            failed.join("; ")
        );
    }
    let wait = after::Upgrade {
        peers: peers.to_vec(),
        version: version.to_owned(),
        until_ms: now() + UPGRADE_WAIT.as_millis() as u64,
    };
    let describe = wait.describe();
    let waiting = after::keep_live_checks(s, origin, checks, wait)?;
    let text = if asked.is_empty() {
        format!("kept the live checks of v{version}, as {describe} already")
    } else {
        format!(
            "asked {} to upgrade to v{version}, and kept the live checks to run once \
             {describe}",
            after::names(&asked)
        )
    };
    Ok(Done {
        text,
        result: json!({
            "version": version,
            "asked": asked,
            "waiting": waiting,
            "hours": UPGRADE_WAIT.as_secs() / 3600,
        }),
    })
}

/// The release tools as `tools/list` gives them.
pub(super) fn tools() -> Vec<Value> {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let always = "It always asks the owner to approve first, even when this session lets you \
                  act on your own, and ends your turn.";
    vec![
        json!({
            "name": "release_notes",
            "description": format!(
                "Save the pull requests merged into the default branch since the last \
                 release, with the issues they close, grouped by kind, as a knowledge topic \
                 the release plan reads. {always}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": text("owner/name; leave it out for the tracker's repository."),
                    "since": text("The last release's tag; leave it out for the latest \
                                   published release."),
                    "topic": text("The knowledge topic to save them as (default \
                                   release-changes)."),
                },
            },
        }),
        json!({
            "name": "release_bump",
            "description": format!(
                "Run the release playbook's plan: a peer writes the release notes and chooses \
                 the version from the saved changes (release_notes first), the owner signs \
                 them off, then the peer bumps the version and opens its pull request, merged \
                 once its CI is green. {always}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer": text("The peer that writes the notes and bumps the version."),
                    "folder": text("The peer's clone of the repository (it takes pull request \
                                    steps)."),
                    "build": text("The folder's check that builds it (default build)."),
                    "approver": text("Who signs off the notes and version (default me, the \
                                      owner)."),
                    "list": text("The knowledge topic with the changes (default \
                                  release-changes)."),
                },
                "required": ["peer", "folder"],
            },
        }),
        json!({
            "name": "release_publish",
            "description": format!(
                "Publish a release once its bump merged and main's CI is green: tag the \
                 default branch's head (the bump's merge commit) as the version, wait for the \
                 release workflow to build the assets, check them against SHA256SUMS and \
                 publish the notes as the latest release. Nothing is tagged when the tag \
                 exists, CI isn't green, or the commit has the UX check (ux.yml) and its run \
                 on the commit is missing or didn't pass. It runs in the background: you hear \
                 how it went. {always}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "version": text("The version, which is the tag: v1.3.0."),
                    "notes": text("The accepted release notes (Markdown)."),
                    "sha": text("The commit to tag, on the default branch; leave it out for \
                                 its head."),
                    "repo": text("owner/name; leave it out for the tracker's repository."),
                },
                "required": ["version", "notes"],
            },
        }),
        json!({
            "name": "upgrade_peers",
            "description": format!(
                "Ask peers on the allowlist that let this agent upgrade them to install the \
                 release this agent runs (proofkin --upgrade), and keep the batch's live \
                 checks: a plan whose claims are what the batch's issues promise, with steps \
                 that prove them on those peers. It runs once every peer runs the release, and \
                 its run's evidence is the release's proof. {always}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "version": text("The release, which this agent runs: 1.3.0."),
                    "peers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The peers to upgrade, by name.",
                    },
                    "checks": text("The live checks: a plan with a claim for each thing the \
                                    batch's issues promise."),
                },
                "required": ["version", "peers", "checks"],
            },
        }),
    ]
}

/// What a release tool's call is doing, in plain words.
pub(super) fn doing(name: &str) -> Option<&'static str> {
    Some(match name {
        "release_notes" => "Reading the changes since the last release",
        "release_bump" => "Preparing the release's version bump",
        "release_publish" => "Preparing to publish a release",
        "upgrade_peers" => "Preparing to upgrade peers",
        _ => return None,
    })
}
