//! One automatic release at a time, checkpointed with the linked repository's settings.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Store;
use super::release_auto::{Settings, Trigger};
use crate::Profile;
use crate::backlog::scheduler;
use crate::check_history::now_ms;
use crate::github::{Repo, RepoStore};
use crate::plan::{Plan, ReleaseBump, Target};
use crate::plan_draft::Ask;
use crate::pulls::approvals::Hub;
use crate::pulls::retry::PullRef;
use crate::release_publish::{Gate, GitHub, Refused, protected};
use crate::repo_account::RepoRef;
use crate::tracker::Api;
use crate::upgrade::Version;

pub(crate) mod agents;
mod checks;
mod publish;
#[cfg(test)]
pub(crate) mod tests;

/// How long required or tag workflows may take to appear.
const WAIT: Duration = Duration::from_secs(90 * 60);

/// What the run of a release's bump came through, as its record says, and the record of a run
/// that resumes it: either opens and merges the bump's pull request only while its owner lets
/// the boss release there (#4742).
pub(crate) const VIA: &str = "Automatic release";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Trigger,
    Bump,
    Merge,
    Checks,
    Ready,
    Publish,
    Verify,
    Deploy,
    Restart,
    Deployed,
}

/// One stage as [`Stage::step`] lists it.
struct Step {
    /// What a look at it waits for, as the status says it.
    waits_for: &'static str,
    writes: Writes,
    next: Stage,
    /// Where it returns to when what an earlier stage found no longer holds.
    back: Option<Stage>,
    /// A hold stays until the owner turns the flow off and on. At the others each look tries
    /// again.
    stays_held: bool,
}

/// What a stage writes outside the profile. Each write asks the permission's [`Gate`] first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Writes {
    Nothing,
    /// The bump's plan opens and merges its pull request by itself, so each look confirms the
    /// gate, and the plan asks [`may_bump`].
    BumpPlan,
    Tag,
    /// The release's title, notes and Latest.
    Release,
    /// The boss's own upgrade.
    Install,
}

impl Stage {
    /// The only list of the stages, in their order. [`State::advance`] and [`State::go_back`]
    /// move by it, and [`tick`] says what each one does.
    const fn step(self) -> Step {
        match self {
            Self::Trigger => Step {
                waits_for: "its trigger",
                writes: Writes::Nothing,
                next: Self::Bump,
                back: None,
                stays_held: false,
            },
            Self::Bump => Step {
                waits_for: "the version bump's plan to open its pull request",
                writes: Writes::BumpPlan,
                next: Self::Merge,
                back: None,
                stays_held: false,
            },
            Self::Merge => Step {
                waits_for: "the bump's pull request to merge",
                writes: Writes::BumpPlan,
                next: Self::Checks,
                back: None,
                stays_held: false,
            },
            Self::Checks => Step {
                waits_for: "the required workflows on the merge commit",
                writes: Writes::Nothing,
                next: Self::Ready,
                back: None,
                stays_held: false,
            },
            // The required workflows are looked at once more right before the tag.
            Self::Ready => Step {
                waits_for: "a last look at the required workflows before the tag",
                writes: Writes::Tag,
                next: Self::Publish,
                back: Some(Self::Checks),
                stays_held: false,
            },
            // It goes back when GitHub shows that the tag was never made.
            Self::Publish => Step {
                waits_for: "the tag's workflows and the release's assets",
                writes: Writes::Release,
                next: Self::Verify,
                back: Some(Self::Checks),
                stays_held: true,
            },
            // It makes the release's edit again only when that was lost.
            Self::Verify => Step {
                waits_for: "the published release to be what an upgrade finds",
                writes: Writes::Release,
                next: Self::Deploy,
                back: None,
                stays_held: true,
            },
            // A boss that already runs the version goes straight to Deployed.
            Self::Deploy => Step {
                waits_for: "the boss to be idle, to upgrade itself",
                writes: Writes::Install,
                next: Self::Restart,
                back: None,
                stays_held: true,
            },
            Self::Restart => Step {
                waits_for: "the boss to run the new version",
                writes: Writes::Nothing,
                next: Self::Deployed,
                back: None,
                stays_held: false,
            },
            Self::Deployed => Step {
                waits_for: "GitHub to show it as the latest release",
                writes: Writes::Nothing,
                next: Self::Trigger,
                back: None,
                stays_held: false,
            },
        }
    }

    /// Between two releases nothing is under way.
    fn under_way(self) -> bool {
        !matches!(self, Self::Trigger | Self::Deployed)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct State {
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "scheduler::Set::is_empty")]
    backlog_set: scheduler::Set,
    pub entered_ms: u64,
    pub version: Option<String>,
    pub branch: Option<String>,
    pub since: Option<String>,
    pub plan: Option<String>,
    pub run: Option<String>,
    pub plan_id: Option<u64>,
    pub pull_request: Option<PullRef>,
    pub commit: Option<String>,
    pub hold: Option<String>,
    pub held_ms: Option<u64>,
    /// The named workflows that haven't passed yet, each with how far it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waiting: Vec<String>,
    /// The release of a protected repository under way may not go on (#4742): its owner took
    /// the permission back, or GitHub answers with another repository, name or role than it
    /// needs. `hold` says so and what was already done, also while automatic releases are off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication: Option<publish::Publication>,
    /// The bump ended unmerged, so turning the flow off and on starts another release.
    #[serde(default)]
    pub(super) abandoned: bool,
    /// Why the flow can't look at GitHub at all, apart from its own stage's hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<SetupHold>,
    drafting: bool,
    submitting: bool,
    scheduled_from_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct SetupHold {
    why: String,
    since_ms: u64,
}

pub(crate) struct Progress {
    pub plan: u64,
    /// The run asked about, or the one that resumed it.
    pub run: String,
    pub pull: Option<PullRef>,
    /// It finished or was stopped, and nothing resumed it.
    pub ended: bool,
}

pub(crate) fn merged_bump(run: &crate::runs::RunRecord) -> Option<PullRef> {
    if !run.steps.iter().any(|s| {
        s.step.runs_model()
            && (s.step.id.eq_ignore_ascii_case("bump") || {
                let text = s.step.own_text().to_ascii_lowercase();
                text.contains("bump") && (text.contains("version") || text.contains("cargo.toml"))
            })
    }) {
        return None;
    }
    let mut pulls = run.steps.iter().filter(|s| s.step.pr);
    let pull = pulls.next()?.state.finished_pull()?;
    (pull.merged && pulls.next().is_none()).then(|| pull.link())
}

/// The same drafter and plan runner as the owner's, including their restart journal.
#[async_trait::async_trait]
pub(crate) trait Boss: Sync {
    fn previous(&self, repo: &Repo) -> Result<Option<String>>;
    /// Holds the boss busy while it drafts; None while a restart or an upgrade is due.
    fn admit_draft(&self) -> Option<Box<dyn Send>>;
    async fn draft(&self, ask: Ask) -> Result<String>;
    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64>;
    fn progress(&self, run: &str) -> Result<Option<Progress>>;
    async fn upgrade_file(&self, name: &str, url: &str) -> Result<Vec<u8>>;
    fn attest(&self, repo: &str, bundles: &[u8]) -> Result<crate::upgrade::attestation::Attested>;
    fn running(&self, repo: &Repo) -> Result<Version>;
    /// `manifest`: the SHA-256 of the SHA256SUMS that was verified.
    async fn upgrade(
        &self,
        version: Version,
        manifest: &str,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()>;
    /// The other agents on the boss's machine: how each stands to the boss's `version`, going
    /// by what happened since `since_ms`. Those of the IDs `tracked` were on it: they still are
    /// while they are away or don't say where they run.
    fn machine_agents(
        &self,
        version: Version,
        since_ms: u64,
        tracked: &[&str],
    ) -> Vec<agents::Seen>;
    /// Asks an agent to upgrade to the boss's version, once it is idle.
    fn upgrade_agent(&self, id: &str) -> Result<()>;
}

pub(crate) fn read(profile: &Profile, repo: &Repo) -> Result<Option<State>> {
    Ok(Store::read(&profile.dir, repo)?.release_flow)
}

/// Records why the flow can't reach GitHub, or that it can again.
pub(crate) fn note_setup(
    profile: &Profile,
    repo: &Repo,
    error: Option<&anyhow::Error>,
) -> Result<()> {
    let why = error.map(|error| crate::redact::redact(&format!("{error:#}")).0);
    let known = |flow: &Option<State>| {
        let setup = flow.as_ref().and_then(|s| s.setup.as_ref());
        setup.map(|s| &s.why) == why.as_ref()
    };
    if known(&read(profile, repo)?) {
        return Ok(());
    }
    Store::update(&profile.dir, repo, |store| {
        if store.release_auto.enabled && !known(&store.release_flow) {
            let flow = store
                .release_flow
                .get_or_insert_with(State::waiting_for_trigger);
            let since_ms = flow.setup.as_ref().map_or_else(now_ms, |s| s.since_ms);
            flow.setup = why.clone().map(|why| SetupHold { why, since_ms });
        }
    })
}

/// How long until this repository needs another look. A trigger reads up to 1,000 pull
/// requests, so it isn't read as often as a release under way.
pub(crate) fn next_look(profile: &Profile, repo: &Repo) -> Result<Duration> {
    let store = Store::read(&profile.dir, repo)?;
    let reads_history = store.release_auto.enabled
        && store.release_flow.is_none_or(|s| match s.stage {
            // Until a schedule is due, a look reads nothing from GitHub.
            Stage::Trigger => {
                s.hold.is_some() || !matches!(store.release_auto.trigger, Trigger::Schedule(_))
            }
            stage => stage == Stage::Deployed,
        });
    Ok(Duration::from_secs(if reads_history { 300 } else { 30 }))
}

/// The ordinary Latest poll must leave this release to its own verification and deploy,
/// even while automatic releases are off: that doesn't verify what it published.
pub(crate) fn manages(profile: &Profile, source: &str, version: Version) -> Result<bool> {
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        if repo.host.eq_ignore_ascii_case("github.com") && repo.slug.eq_ignore_ascii_case(source) {
            let store = Store::read(&profile.dir, &repo)?;
            if let Some(state) = store.release_flow
                && state.publication.is_some()
                && state.version == Some(version.to_string())
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether the bump of a release of `slug` on `host` may still open and merge its pull request.
/// On a host with a repository allowed once, a linked `slug` also needs a release under way: a
/// new link to that repository under a new name has neither its permission nor its hold.
pub(crate) fn may_bump(profile: &Profile, host: &str, slug: &str) -> Result<()> {
    let (mut linked, mut under_way) = (false, false);
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        if !repo.host.eq_ignore_ascii_case(host) || !repo.slug.eq_ignore_ascii_case(slug) {
            continue;
        }
        linked = true;
        if let Some(flow) = read(profile, &repo)? {
            if flow.stopped {
                bail!(flow.hold.unwrap_or_else(|| protected(slug)));
            }
            under_way |= flow.stage.under_way();
        }
    }
    let gate = Gate::find(profile, host, slug)?;
    gate.check(slug)?;
    ensure!(
        !linked || under_way || !gate.may_be_renamed()?,
        "no automatic release of {slug} is under way here, so a release's bump can't go there: \
         it may be a protected repository's new name"
    );
    Ok(())
}

/// The live snapshot needs the hold and its destination, not a copy of the plan. A release its
/// owner stopped stays, not `enabled`, so that its card says what was done. So does one whose
/// machine still has agents to upgrade: then without a hold, as nothing goes on.
pub(crate) fn cards(profile: &Profile) -> Result<Vec<Value>> {
    let mut cards = Vec::new();
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        let store = Store::read(&profile.dir, &repo)?;
        let agents = store.release_agents;
        if let Some(s) = store.release_flow
            && (store.release_auto.enabled
                || s.stopped
                || agents.as_ref().is_some_and(agents::Agents::behind))
        {
            let (hold, held_ms) = if store.release_auto.enabled || s.stopped {
                s.shown_hold()
            } else {
                (None, None)
            };
            let waiting = if hold.is_none() { &s.waiting[..] } else { &[] };
            cards.push(json!({
                "folder":repo.name, "repo":repo.slug, "enabled":store.release_auto.enabled,
                "stage":s.stage, "entered_ms":s.entered_ms,
                "version":s.version, "plan_id":s.plan_id, "run":s.run, "pull_request":s.pull_request,
                "commit":s.commit, "hold":hold, "held_ms":held_ms, "waiting":waiting,
                "agents":agents.as_ref().map(agents::Agents::card),
            }));
        }
    }
    Ok(cards)
}

/// Where the release of `repo` is, what it waits for, and how the upgrade of each agent on the
/// boss's machine to its last release stands, in a line. None without a card.
pub(crate) fn status(profile: &Profile, repo: &Repo) -> Result<Option<String>> {
    let store = Store::read(&profile.dir, repo)?;
    let enabled = store.release_auto.enabled;
    let agents = store.release_agents;
    let behind = agents.as_ref().is_some_and(agents::Agents::behind);
    let agents = agents.and_then(|agents| agents.line());
    let Some(state) = store.release_flow.filter(|s| enabled || s.stopped) else {
        let agents = agents.filter(|_| behind);
        return Ok(agents.map(|agents| format!("automatic releases are off; {agents}")));
    };
    let version = state
        .version
        .as_ref()
        .map_or_else(String::new, |version| format!("v{version}, "));
    let stage = serde_json::to_value(state.stage)?;
    let stage = stage.as_str().context("a stage without a name")?;
    let why = match state.shown_hold().0 {
        Some(hold) => format!("on hold: {hold}"),
        None if state.waiting.is_empty() => format!("waits for {}", state.stage.step().waits_for),
        None => format!("waits for {}", state.waiting.join(", ")),
    };
    let agents = agents.map_or_else(String::new, |agents| format!("; {agents}"));
    Ok(Some(format!("{version}stage {stage}, {why}{agents}")))
}

impl State {
    pub(super) fn waiting_for_trigger() -> Self {
        let now = now_ms();
        Self {
            stage: Stage::Trigger,
            backlog_set: scheduler::Set::new(),
            entered_ms: now,
            version: None,
            branch: None,
            since: None,
            plan: None,
            run: None,
            plan_id: None,
            pull_request: None,
            commit: None,
            hold: None,
            held_ms: None,
            waiting: Vec::new(),
            stopped: false,
            publication: None,
            abandoned: false,
            setup: None,
            drafting: false,
            submitting: false,
            scheduled_from_ms: now,
        }
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.entered_ms = now_ms();
        self.hold = None;
        self.held_ms = None;
        self.waiting.clear();
        self.stopped = false;
        self.abandoned = false;
    }

    /// The boss runs the version: its set counts as released, and the other agents on its
    /// machine follow. Neither waits for the other, and a replay after a restart does neither
    /// again.
    fn deployed(&self, profile: &Profile, repo: &Repo, boss: &dyn Boss) -> Result<()> {
        let version = self.version.as_deref();
        let version = version.context("missing release version")?;
        scheduler::deployed(profile, repo, &self.backlog_set, version)?;
        agents::begin(profile, repo, version, boss)
    }

    fn advance(&mut self) {
        self.enter(self.stage.step().next);
    }

    /// Stays where it is at a stage without a way back.
    fn go_back(&mut self) {
        if let Some(stage) = self.stage.step().back {
            self.enter(stage);
        }
    }

    /// Why it can't go on, and since when: that GitHub can't be asked at all comes first.
    fn shown_hold(&self) -> (Option<&str>, Option<u64>) {
        match self.setup.as_ref().filter(|_| !self.stopped) {
            Some(setup) => (Some(&setup.why), Some(setup.since_ms)),
            None => (self.hold.as_deref(), self.held_ms),
        }
    }

    /// Its owner took back the permission to release `slug`: says so, and what was already
    /// done, unless no release is under way.
    pub(super) fn stop(&mut self, slug: &str) {
        if self.stopped || !self.stage.under_way() {
            return;
        }
        let before = self
            .hold
            .take()
            .map_or_else(String::new, |why| format!(". Before that: {why}"));
        self.hold = Some(format!(
            "{}: its owner took the permission back, so the release stopped. {}{before}",
            protected(slug),
            self.done()
        ));
        self.held_ms = Some(now_ms());
        self.stopped = true;
    }

    /// Whether turning the flow off and on again starts another release: its bump ended
    /// unmerged, or was held before it had a plan. One that only its owner stopped goes on.
    pub(super) fn starts_over(&self) -> bool {
        let undrafted = self.hold.is_some() && self.plan.is_none();
        self.abandoned || (undrafted && (self.drafting || !self.stopped))
    }

    /// The same release as `other`, whatever its hold says.
    fn same_but_hold(&self, other: &Self) -> bool {
        let mut other = other.clone();
        other.hold.clone_from(&self.hold);
        other.held_ms = self.held_ms;
        other.stopped = self.stopped;
        *self == other
    }

    /// Only the owner re-arms a failed publication. A tag or release edit is then made
    /// again only when GitHub shows that it never happened; an install never is.
    pub(super) fn resume_publication(&mut self) {
        if self.stopped || self.stage.step().stays_held {
            self.hold = None;
            self.held_ms = None;
            self.stopped = false;
        }
    }

    fn due(&self, trigger: &Trigger, now: u64) -> Result<bool> {
        let Trigger::Schedule(when) = trigger else {
            return Ok(true);
        };
        let from = Local
            .timestamp_millis_opt(self.scheduled_from_ms.try_into()?)
            .single()
            .context("invalid release schedule time")?;
        Ok(crate::schedule::When::parse(when)?
            .next_after(&from)
            .timestamp_millis()
            <= now.try_into()?)
    }

    async fn trigger(
        &mut self,
        api: &dyn Api,
        gate: &Gate<'_>,
        repo: &Repo,
        trigger: &Trigger,
    ) -> Result<()> {
        let now = now_ms();
        if self.stage == Stage::Trigger && !self.due(trigger, now)? {
            return Ok(());
        }
        let (notes, signals) = crate::release_notes::batch(api, &repo.slug, None).await?;
        ensure!(
            notes.repo.eq_ignore_ascii_case(&repo.slug),
            "repository changed"
        );
        gate.check_node(&repo.slug, signals.node.as_deref())?;
        let old: Version = notes.since.parse()?;
        if self.stage == Stage::Deployed {
            // Don't start a second bump from a stale Latest read.
            let ready: Version = self
                .version
                .as_deref()
                .context("missing version")?
                .parse()?;
            if old < ready {
                return Ok(());
            }
            *self = Self::waiting_for_trigger();
            return Ok(());
        }
        ensure!(
            notes.notes.is_empty(),
            "incomplete release notes: {}",
            notes.notes.join("; ")
        );
        let count = notes
            .groups
            .iter()
            .flat_map(|g| &g.pull_requests)
            .map(|pr| pr.number)
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let met = match trigger {
            Trigger::After(n) => count >= n.get() as usize,
            Trigger::Urgent => signals.urgent,
            Trigger::AfterSet => {
                signals.completed_set || (!self.backlog_set.is_empty() && count > 0)
            }
            Trigger::Schedule(_) => {
                self.scheduled_from_ms = now;
                count > 0
            }
        };
        if met {
            self.version = Some(old.next_patch()?.to_string());
            self.since = Some(notes.since);
            self.branch = Some(notes.branch);
            self.advance();
        }
        Ok(())
    }

    fn policy(&self, repo: &Repo, text: &str) -> Result<ReleaseBump> {
        let old = self
            .since
            .as_deref()
            .context("missing previous release")?
            .parse()?;
        let new = self
            .version
            .as_deref()
            .context("missing release version")?
            .parse()?;
        let plan = Plan::parse(text)?;
        let [work, ok, pr] = plan.steps.as_slice() else {
            bail!("expected just the version bump, its sign-off and a pull request");
        };
        ensure!(
            work.runs_model()
                && work.share.as_deref() == Some(&repo.name)
                && work.prompt.contains(&format!("{new}"))
                && ok.approve
                && matches!(&ok.target, Target::Peer(name) if name == "me")
                && ok.after == std::slice::from_ref(&work.id)
                && !ok.delegate_off
                && !plan.delegate_off
                && pr.pr
                && pr.share == work.share
                && pr.after.contains(&ok.id)
                && plan.supersedes.is_empty()
                && !plan.names_issues()
                && plan
                    .steps
                    .iter()
                    .all(|s| s.save.is_none() && s.applies_changes().is_none()),
            "the release needs a bump to {new} in {}, approve @me after it, then its pull request",
            repo.name
        );
        Ok(ReleaseBump {
            repository: RepoRef {
                host: repo.host.clone(),
                slug: repo.slug.clone(),
            },
            signoff: ok.id.clone(),
            old,
            new,
        })
    }

    async fn draft(&mut self, repo: &Repo, boss: &dyn Boss) -> Result<()> {
        let previous = boss.previous(repo)?;
        let version = self.version.as_deref().context("missing release version")?;
        let request = format!(
            "Bump {} in folder {} to {version}. Change only the package version in Cargo.toml \
             and its own Cargo.lock entry. Exactly three steps: bump (say {version} in the task), \
             sign off the signed patch with approve @me after bump, then pr after the sign-off \
             in the same folder. No issue, supersedes, tag, publish or deployment.",
            repo.slug, repo.name
        );
        let ask = Ask {
            goal: previous.is_none().then(|| request.clone()),
            note: previous.is_some().then_some(request),
            plan: previous,
            ..Default::default()
        };
        let text = boss.draft(ask).await?;
        self.policy(repo, &text)?;
        self.plan = Some(text);
        self.run = Some(crate::runs::new_run_id());
        self.drafting = false;
        Ok(())
    }

    async fn bump(
        &mut self,
        repo: &Repo,
        boss: &dyn Boss,
        reserve: impl FnOnce(&State) -> Result<()>,
    ) -> Result<()> {
        let run = self.run.as_deref().context("missing release run")?;
        let text = self.plan.as_deref().context("missing release plan")?;
        if let Some(progress) = boss.progress(run)? {
            self.submitting = false;
            self.plan_id = Some(progress.plan);
            self.run = Some(progress.run);
            self.abandoned = progress.ended && progress.pull.is_none();
            ensure!(
                !self.abandoned,
                "Plan {} ended without a bump pull request",
                progress.plan
            );
            if let Some(pull) = progress.pull {
                ensure!(
                    pull.in_repo(&repo.host, &repo.slug),
                    "the bump pull request is not in {}",
                    repo.slug
                );
                self.pull_request = Some(pull);
                self.advance();
            }
        } else {
            self.abandoned = self.plan_id.is_some() || self.submitting;
            ensure!(
                !self.abandoned,
                "the saved bump run {run} is missing; check the plan before continuing"
            );
            let policy = self.policy(repo, text)?;
            self.submitting = true;
            reserve(self)?;
            let started = boss.submit(run, text, policy).await;
            // The runner returns an error only before it checkpoints and launches.
            self.submitting = false;
            self.plan_id = Some(started?);
        }
        Ok(())
    }

    async fn merge(&mut self, profile: &Profile, hub: &dyn Hub, repo: &Repo) -> Result<()> {
        let number = self
            .pull_request
            .as_ref()
            .context("missing bump pull request")?
            .number;
        let pr = hub
            .get(&format!("repos/{}/pulls/{number}", repo.slug))
            .await?;
        self.abandoned = pr["state"] == "closed" && pr["merged"] == false;
        let branch = self.branch.as_deref().context("missing default branch")?;
        let base = &pr["base"];
        ensure!(
            base["ref"] == branch
                && base["repo"]["default_branch"] == branch
                && base["repo"]["full_name"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&repo.slug)),
            "pull request #{number} does not target the default branch {branch} of {}",
            repo.slug
        );
        if pr["merged"] == true {
            let sha = pr["merge_commit_sha"]
                .as_str()
                .context("missing merge commit")?;
            self.commit = Some(crate::release_publish::commit_id(sha)?);
            // The release tags this commit, so it also has the work of a set that finished
            // after the release began but before this merge.
            if let Some(merged) = pr["merged_at"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .and_then(|at| at.timestamp().try_into().ok())
            {
                let covered = scheduler::covered_set(profile, repo, merged)?;
                if !covered.is_empty() {
                    self.backlog_set = covered;
                }
            }
            self.advance();
        } else {
            ensure!(
                pr["state"] == "open",
                "pull request #{number} closed without merging"
            );
        }
        Ok(())
    }
}

/// One look per repository at a time. No lock spans a GitHub read, a draft or a plan launch.
pub(crate) async fn tick(
    profile: &Profile,
    repo: &Repo,
    github: &(impl Hub + GitHub),
    boss: &dyn Boss,
) -> Result<()> {
    let store = Store::read(&profile.dir, repo)?;
    let settings = store.release_auto;
    if !settings.enabled {
        return Ok(());
    }
    // A checkpoint can predate the restrictions on enabling a repository.
    let gate = super::release_auto::check_repo(profile, repo)?;
    let mut before = store.release_flow;
    let mut state = before.clone().unwrap_or_else(State::waiting_for_trigger);
    // A write whose checkpoint wasn't kept was never made.
    let mut unreserved = false;
    let reserve = |reserved: &State| -> Result<()> {
        unreserved = true;
        save(&gate, repo, &settings, &before, reserved, false)?;
        unreserved = false;
        before = Some(reserved.clone());
        Ok(())
    };
    // The bump's plan signs off, opens and merges its pull request by the store alone, so each
    // look checks for it that GitHub still answers with the repository its owner allowed.
    let bumping = state.stage.step().writes == Writes::BumpPlan && !state.drafting;
    let confirmed = if bumping {
        gate.confirm(github, &repo.slug).await
    } else {
        Ok(())
    };
    let result = match state.stage {
        _ if confirmed.is_err() => confirmed,
        // One held before its installation ends too once the owner upgraded the boss by hand.
        stage
            if stage.step().stays_held
                && state.hold.is_some()
                && !(stage == Stage::Deploy && matches!(state.runs_on(repo, boss), Ok(true))) =>
        {
            return Ok(());
        }
        Stage::Trigger | Stage::Deployed => {
            if state.stage == Stage::Deployed {
                // Replay the acknowledgement if the boss stopped between the two saves.
                state.deployed(profile, repo, boss)?;
            } else {
                state.backlog_set = scheduler::pending_set(profile, repo)?;
            }
            state.trigger(github, &gate, repo, &settings.trigger).await
        }
        Stage::Bump if state.plan.is_none() => {
            if state.drafting {
                if state.hold.is_some() {
                    return Ok(());
                }
                Err(anyhow::anyhow!(
                    "release drafting was interrupted; check the bump with the owner"
                ))
            } else {
                let Some(_busy) = boss.admit_draft() else {
                    return Ok(());
                };
                // Reserve the model call durably. A crash cannot cause a second draft.
                state.drafting = true;
                save(&gate, repo, &settings, &before, &state, false)?;
                before = Some(state.clone());
                state.draft(repo, boss).await
            }
        }
        Stage::Bump => state.bump(repo, boss, reserve).await,
        Stage::Merge => state.merge(profile, github, repo).await,
        Stage::Checks | Stage::Ready => {
            // A restart, a rerun or a settings change can invalidate a saved green result.
            match checks::green(github, repo, &settings, &state).await {
                Ok(checks::Look::Green) if state.stage == Stage::Ready => {
                    state.tag(github, &gate, repo, reserve).await
                }
                Ok(checks::Look::Green) => {
                    state.advance();
                    Ok(())
                }
                Ok(checks::Look::Waits(workflows)) => {
                    state.go_back();
                    // What failed keeps its hold until everything passes.
                    if state.hold.is_some() {
                        return Ok(());
                    }
                    state.waiting = workflows;
                    Ok(())
                }
                Err(error) => {
                    state.go_back();
                    state.waiting.clear();
                    Err(error)
                }
            }
        }
        Stage::Publish => state.publish(github, &gate, reserve).await,
        Stage::Verify => state.verify(github, &gate, boss).await,
        Stage::Deploy | Stage::Restart => state.deploy(repo, boss, reserve).await,
    };
    let mut refused = false;
    match result {
        Ok(()) => {
            state.hold = None;
            state.held_ms = None;
            state.stopped = false;
        }
        Err(error) => {
            let refusal = error.downcast_ref::<Refused>();
            refused = refusal.is_some();
            // GitHub not answering is no reason to stop the bump's plan for good.
            if bumping && refusal.is_some_and(|refusal| !refusal.unanswered) {
                state.stopped = true;
            }
            let mut why = crate::redact::redact(&format!("{error:#}")).0;
            if refused {
                why += &format!(". {}", state.done());
            }
            state.hold = Some(why);
            state.held_ms.get_or_insert_with(now_ms);
        }
    }
    if before.as_ref() != Some(&state) {
        if let Err(error) = save(&gate, repo, &settings, &before, &state, false) {
            if unreserved || state.stage == Stage::Trigger || gate.check(&repo.slug).is_ok() {
                return Err(error);
            }
            // The permission went while it worked: keep what it did meanwhile.
            if refused {
                state.hold = None;
                state.stopped = false;
            }
            state.stop(&repo.slug);
            save(&gate, repo, &settings, &before, &state, true)?;
        }
        if state.stage == Stage::Deployed {
            state.deployed(profile, repo, boss)?;
        }
    }
    Ok(())
}

/// Keeps `state` unless something else changed the flow since `before`, or its protected
/// repository may no longer be released. A `stopping` one is kept then too: it goes no further.
fn save(
    gate: &Gate<'_>,
    repo: &Repo,
    settings: &Settings,
    before: &Option<State>,
    state: &State,
    stopping: bool,
) -> Result<()> {
    Store::update(gate.dir(), repo, |store| {
        if !stopping {
            gate.check_kept(&repo.slug, store.release_permission.is_some())?;
        }
        // Taking the permission back or giving it again changes only the hold.
        let same = match (&store.release_flow, before) {
            (Some(kept), Some(before)) if gate.protects(&repo.slug) => kept.same_but_hold(before),
            (kept, before) => kept == before,
        };
        ensure!(
            same && (stopping
                || store.release_auto == *settings
                || before.as_ref().is_some_and(|s| s.drafting || s.submitting)),
            "automatic release settings or state changed"
        );
        store.release_flow = Some(state.clone());
        Ok(())
    })?
}
