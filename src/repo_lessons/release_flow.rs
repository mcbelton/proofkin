//! One automatic release at a time, checkpointed with the linked repository's settings.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::release_auto::{Settings, Trigger};
use super::{By, Store};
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
mod deploy;
mod paused;
mod publish;
mod repairs;
#[cfg(test)]
pub(crate) mod tests;

pub use paused::{Answer, Confirm, pause, resume};
use repairs::Main;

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
    /// Where [`State::go_back`] returns to when what an earlier stage found no longer holds.
    back: Option<Stage>,
    /// A hold stays until the owner turns the flow off and on, but for one about the tag's
    /// workflow. At the others each look tries again.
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
    /// move by it, and [`tick`] says what each one does. Three things are apart from it:
    ///
    /// - A pause by hand or for a fix ([`paused`]) isn't a stage: it stops the flow where it is.
    ///   By hand that can be any stage before the tag.
    /// - After a fix ([`repairs`]) the release goes on at its stage, but with a newer commit of
    ///   main at Checks. At Publish the next patch version takes its place instead, from Bump.
    /// - A version that doesn't start or fails its check at Restart ([`deploy`]) isn't released:
    ///   the boss goes back to the version before, and the flow to Trigger once that is fixed.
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
            // It goes back when GitHub shows that the tag was never made. While it is held for
            // the workflow its tag started, the looks go on ([`State::watches_tag`]): a re-run
            // by hand or a fix can still let it go on.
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
            // A boss that already runs the version goes straight to Deployed, once it passed
            // its check.
            Self::Deploy => Step {
                waits_for: "the boss to be idle, to upgrade itself",
                writes: Writes::Install,
                next: Self::Restart,
                back: None,
                stays_held: true,
            },
            // Until the new version passed its check, it doesn't count as released.
            Self::Restart => Step {
                waits_for: "the boss to run the new version and pass its check",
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
    /// Paused by hand or for a fix, and what was done about the failure.
    #[serde(
        default,
        rename = "paused",
        skip_serializing_if = "paused::Pauses::is_empty"
    )]
    pauses: paused::Pauses,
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
    /// The boss itself, as the audit log names it.
    fn me(&self) -> By;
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
    /// Whether the boss works as the version it runs, which a release just deployed.
    async fn check(&self, repo: &Repo) -> Result<()>;
    /// Installs `to` in place of `from` once the boss is idle, and restarts it.
    async fn go_back(&self, from: Version, to: Version) -> Result<()>;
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
    boss: &By,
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
    let noted = Store::update(&profile.dir, repo, |store| {
        (store.release_auto.enabled && !known(&store.release_flow)).then(|| {
            let before = store.release_flow.clone();
            let flow = store
                .release_flow
                .get_or_insert_with(State::waiting_for_trigger);
            let since_ms = flow.setup.as_ref().map_or_else(now_ms, |s| s.since_ms);
            flow.setup = why.clone().map(|why| SetupHold { why, since_ms });
            (before, flow.clone())
        })
    })?;
    if let Some((before, now)) = noted {
        paused::audit_change(profile, repo, boss, before.as_ref(), &now);
    }
    Ok(())
}

/// How long until this repository needs another look. A trigger reads up to 1,000 pull
/// requests, so it isn't read as often as a release under way.
pub(crate) fn next_look(profile: &Profile, repo: &Repo) -> Result<Duration> {
    let store = Store::read(&profile.dir, repo)?;
    let reads_history = store.release_auto.enabled
        && store.release_flow.is_none_or(|s| match s.stage {
            // Paused, it reads nothing, and goes on soon after it is resumed.
            _ if s.pauses.stop_the_flow() => false,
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
            if let Some(state) = store.release_flow {
                let version = Some(version.to_string());
                // The version a release takes the place of was never verified either.
                if state.pauses.replaces == version
                    || (state.publication.is_some() && state.version == version)
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// A release whose version bump is about to merge, so other merges wait for it (#4743).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merging {
    pub version: String,
    /// The bump's pull request and plan run.
    pub pull: u64,
    pub run: Option<String>,
    /// The issue of a fix it was resumed without.
    pub fixed_by: Option<u64>,
}

/// The release of `slug` whose version bump is open and going on, or being brought up to date:
/// not one that is paused, needs its owner or waits for a fix.
pub(crate) fn merging(profile: &Profile, slug: &str) -> Result<Option<Merging>> {
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        if !repo.slug.eq_ignore_ascii_case(slug) {
            continue;
        }
        let store = Store::read(&profile.dir, &repo)?;
        if store.release_auto.enabled
            && let Some(state) = store.release_flow
            && let Some(merging) = state.merging()
        {
            return Ok(Some(merging));
        }
    }
    Ok(None)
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
            let mut s = s;
            // Only its agents are shown: nothing goes on with the release itself.
            if !store.release_auto.enabled && !s.stopped {
                s.setup = None;
                s.hold = None;
                s.held_ms = None;
                s.waiting.clear();
                s.pauses = paused::Pauses::default();
            }
            let (hold, held_ms) = s.shown_hold();
            let mut card = json!({
                "folder":repo.name, "repo":repo.slug, "enabled":store.release_auto.enabled,
                "stage":s.stage, "entered_ms":s.entered_ms,
                "version":s.version, "plan_id":s.plan_id, "run":s.run, "pull_request":s.pull_request,
                "commit":s.commit, "hold":hold, "held_ms":held_ms, "waiting":s.shown_waiting(),
                "agents":agents.as_ref().map(agents::Agents::card),
            });
            if let (Value::Object(card), Value::Object(pause)) = (&mut card, s.pause_fields(&repo))
            {
                card.extend(pause);
            }
            cards.push(card);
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
    let why = state.why();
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
            pauses: paused::Pauses::default(),
            drafting: false,
            submitting: false,
            scheduled_from_ms: now,
        }
    }

    fn merging(&self) -> Option<Merging> {
        let going_on = self.stage == Stage::Merge
            && !self.abandoned
            && self.hold.is_none()
            && self.setup.is_none()
            && self.pauses.by_hand.is_none()
            && self.pauses.for_fix.is_none();
        let pull = self.pull_request.as_ref().filter(|_| going_on)?;
        let again = self.pauses.check_again.as_ref();
        Some(Merging {
            version: self.version.clone()?,
            pull: pull.number,
            run: self.run.clone(),
            fixed_by: again
                .and_then(|check| check.fixed_by.as_ref())
                .filter(|by| by.kind == paused::FixerKind::Issue)
                .map(|by| by.number),
        })
    }

    pub(super) fn published(&self) -> bool {
        self.publication.is_some()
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

    /// Whether the bump's plan may be at work, which signs off, opens and merges its pull request
    /// by the store alone, also while the release is paused. So each look checks for it that
    /// GitHub still answers with the repository its owner allowed.
    fn bumping(&self) -> bool {
        self.stage.step().writes == Writes::BumpPlan && !self.drafting
    }

    /// Takes in what [`Gate::confirm`] said of a paused release's bump. A clear refusal stops it
    /// and a right answer lets it go on: neither ends a pause. GitHub not answering is an error.
    fn reconfirmed(&mut self, confirmed: Result<()>) -> Result<()> {
        match confirmed {
            Ok(()) => {
                if self.stopped {
                    self.hold = None;
                    self.held_ms = None;
                    self.stopped = false;
                }
                Ok(())
            }
            Err(error)
                if error
                    .downcast_ref::<Refused>()
                    .is_some_and(|refusal| !refusal.unanswered) =>
            {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                self.hold = Some(format!("{why}. {}", self.done()));
                self.held_ms.get_or_insert_with(now_ms);
                self.stopped = true;
                Ok(())
            }
            Err(error) => Err(error),
        }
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

    /// Why it can't go on, and since when: that GitHub can't be asked at all comes first, also
    /// while it is paused for a fix, as the boss can't see then that the fix is in. Else a pause
    /// for a fix is no hold.
    fn shown_hold(&self) -> (Option<&str>, Option<u64>) {
        match self.setup.as_ref().filter(|_| !self.stopped) {
            Some(setup) => (Some(&setup.why), Some(setup.since_ms)),
            None if self.pauses.for_fix.is_some() && !self.stopped => (None, None),
            None => (self.hold.as_deref(), self.held_ms),
        }
    }

    /// The workflows it waits for: none while a hold or a pause keeps it from going on.
    fn shown_waiting(&self) -> &[String] {
        let paused = self.pauses.by_hand.is_some() || self.pauses.for_fix.is_some();
        if paused || self.shown_hold().0.is_some() {
            return &[];
        }
        &self.waiting
    }

    /// What it waits for, as the status says it: its hold and its pauses come before its stage.
    fn why(&self) -> String {
        let mut why = Vec::new();
        if let Some(paused) = &self.pauses.by_hand {
            why.push(format!(
                "paused by hand by {} from {}",
                paused.by, paused.from
            ));
        }
        if let Some(hold) = self.shown_hold().0 {
            why.push(format!("on hold: {hold}"));
        }
        if let Some(fix) = self.pauses.for_fix.as_ref().filter(|_| !self.stopped) {
            why.push(format!(
                "paused while this is being fixed: {}; it waits for {}",
                fix.what, fix.waits_for
            ));
        }
        if !why.is_empty() {
            return why.join("; ");
        }
        let waiting = self.shown_waiting();
        if let Some(again) = &self.pauses.check_again {
            return format!("waits for its failed check to run again: {}", again.what);
        }
        match self.pauses.repair.waits_for() {
            Some(repair) => format!("waits for {repair}"),
            None if waiting.is_empty() => format!("waits for {}", self.stage.step().waits_for),
            None => format!("waits for {}", waiting.join(", ")),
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

    /// Turning the flow off and on again makes a release whose tag's workflow failed, with nothing
    /// to fix that, give way to the next version: whether it does. It keeps its publication until
    /// a look has left its release a draft that names that version.
    pub(super) fn gives_way(&mut self) -> bool {
        let Some(what) = self.failed_tag().map(str::to_owned) else {
            return false;
        };
        self.pauses.failed_jobs_rerun = false;
        self.pauses.repair.fix_is_in(self.stage, what);
        self.hold = None;
        self.held_ms = None;
        self.stopped = false;
        true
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
            // Main already has the version whose place this one takes, and its tag stays.
            let last = self.replaced_version()?.map_or(old, |v| v.max(old));
            self.version = Some(last.next_patch()?.to_string());
            self.since = Some(notes.since);
            self.branch = Some(notes.branch);
            self.advance();
        }
        Ok(())
    }

    fn replaced_version(&self) -> Result<Option<Version>> {
        let replaces = self.pauses.replaces.as_deref();
        replaces.map(str::parse).transpose()
    }

    /// The release that takes this one's place as `version`. Its pauses and repairs start afresh,
    /// and it saves what failed here.
    fn successor(&self, version: String, what: String) -> Self {
        let mut next = Self::waiting_for_trigger();
        next.stage = Stage::Bump;
        next.version = Some(version);
        next.branch = self.branch.clone();
        next.since = self.since.clone();
        next.backlog_set = self.backlog_set.clone();
        next.pauses.replaces = self.version.clone();
        next.pauses.replaced = Some(paused::Replaced {
            what,
            tried: self.pauses.tried.clone(),
        });
        next
    }

    fn policy(&self, repo: &Repo, text: &str) -> Result<ReleaseBump> {
        let since = self.since.as_deref().context("missing previous release")?;
        let since: Version = since.parse()?;
        let old = self.replaced_version()?.map_or(since, |v| v.max(since));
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

    /// The bump's plan, if it ended and nothing resumed it.
    fn ended_plan(&self, boss: &dyn Boss) -> Result<Option<u64>> {
        let Some(run) = &self.run else {
            return Ok(None);
        };
        let progress = boss.progress(run)?.filter(|progress| progress.ended);
        Ok(progress.map(|progress| progress.plan))
    }

    /// Nothing merges the bump's open pull request once its plan `ended`, so the release needs
    /// its owner, and other merges don't wait for it.
    fn still_followed(&self, ended: Option<u64>) -> Result<()> {
        let number = self.pull_request.as_ref().map(|pull| pull.number);
        let (Some(plan), Some(number)) = (ended, number) else {
            return Ok(());
        };
        anyhow::bail!(
            "Plan {plan} ended, but the version bump's pull request #{number} is still open: \
             resume the plan, or merge or close the pull request"
        )
    }

    /// The head of the bump's pull request while it is open.
    async fn merge(
        &mut self,
        profile: &Profile,
        hub: &dyn Hub,
        repo: &Repo,
    ) -> Result<Option<String>> {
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
            self.pauses.check_again = None;
            self.pauses.failed_jobs_rerun = false;
            self.pauses.repair.over();
            return Ok(None);
        }
        ensure!(
            pr["state"] == "open",
            "pull request #{number} closed without merging"
        );
        let head = pr["head"]["sha"]
            .as_str()
            .context("GitHub didn't give the head of the bump pull request")?;
        Ok(Some(head.to_owned()))
    }
}

/// One look per repository at a time. No lock spans a GitHub read, a draft or a plan launch.
pub(crate) async fn tick(
    profile: &Profile,
    repo: &Repo,
    github: &(impl Hub + GitHub),
    boss: &dyn Boss,
) -> Result<()> {
    match look(profile, repo, github, boss).await {
        Err(error) if error.is::<paused::PausedByHand>() => Ok(()),
        looked => looked,
    }
}

async fn look(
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
    let me = boss.me();
    let repairs = repairs::Repairs {
        profile,
        repo,
        hub: github,
        api: github,
        gate: &gate,
        boss,
        me: &me,
    };
    if let Some(stopped) = &before
        && stopped.pauses.stop_the_flow()
        && !stopped.pauses.runs_check_again(stopped.stage)
    {
        if !stopped.bumping() {
            return repairs.watch(stopped).await;
        }
        let mut state = stopped.clone();
        state.reconfirmed(gate.confirm(github, &repo.slug).await)?;
        if state != *stopped {
            save(&repairs, &gate, &settings, &before, &state, false)?;
        }
        if state.stopped {
            return Ok(());
        }
        return repairs.watch(&state).await;
    }
    let mut state = before.clone().unwrap_or_else(State::waiting_for_trigger);
    // A write whose checkpoint wasn't kept was never made.
    let mut unreserved = false;
    let mut reserve = |reserved: &State| -> Result<()> {
        unreserved = true;
        save(&repairs, &gate, &settings, &before, reserved, false)?;
        unreserved = false;
        before = Some(reserved.clone());
        Ok(())
    };
    let bumping = state.bumping();
    let confirmed = if bumping {
        gate.confirm(github, &repo.slug).await
    } else {
        Ok(())
    };
    if bumping && confirmed.is_ok() {
        // Also when this look pauses it for a fix.
        state.stopped = false;
    }
    let result = match state.stage {
        _ if confirmed.is_err() => confirmed,
        // Only the owner re-arms these, except while the tag's workflow itself is watched. One
        // held before its installation ends too once the owner upgraded the boss by hand.
        stage
            if stage.step().stays_held
                && state.hold.is_some()
                && !state.watches_tag()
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
                save(&repairs, &gate, &settings, &before, &state, false)?;
                before = Some(state.clone());
                state.draft(repo, boss).await
            }
        }
        Stage::Bump => state.bump(repo, boss, reserve).await,
        Stage::Merge => {
            // Read the plan first: it ends after its pull request merged.
            let ended = state.ended_plan(boss)?;
            match state.merge(profile, github, repo).await {
                Ok(Some(head)) => match repairs.bump(&mut state, &head, &mut reserve).await {
                    Ok(Some(failed)) => {
                        if before.as_ref() != Some(&state) {
                            save(&repairs, &gate, &settings, &before, &state, false)?;
                        }
                        return paused::pause_for_fix(profile, repo, &me, failed);
                    }
                    Ok(None) => state.still_followed(ended),
                    Err(error) => Err(error),
                },
                merged => merged.map(|_| ()),
            }
        }
        Stage::Checks | Stage::Ready | Stage::Publish => {
            let looked = if state.stage == Stage::Publish {
                repairs.tag(&mut state, &mut reserve).await
            } else {
                // A restart, a rerun or a settings change can invalidate a saved green result.
                repairs.main(&mut state, &settings, &mut reserve).await
            };
            match looked {
                Ok(Main::Passed) if state.stage == Stage::Publish => {
                    state.publish(github, &gate, reserve).await
                }
                Ok(Main::Passed) if state.stage == Stage::Ready => {
                    state.tag(github, &gate, repo, reserve).await
                }
                Ok(Main::Passed) => {
                    state.advance();
                    Ok(())
                }
                Ok(Main::Failed(failed)) => {
                    if before.as_ref() != Some(&state) {
                        save(&repairs, &gate, &settings, &before, &state, false)?;
                    }
                    return paused::pause_for_fix(profile, repo, &me, failed);
                }
                // What held it isn't settled until the checks that run now pass.
                Ok(Main::Waits(_)) if state.hold.is_some() => {
                    if before.as_ref() != Some(&state) {
                        save(&repairs, &gate, &settings, &before, &state, false)?;
                    }
                    return Ok(());
                }
                Ok(Main::Waits(workflows)) => {
                    state.waiting = workflows;
                    Ok(())
                }
                Err(error) => {
                    if state.stage == Stage::Ready {
                        state.go_back();
                    }
                    state.waiting.clear();
                    Err(error)
                }
            }
        }
        Stage::Verify => state.verify(github, &gate, boss).await,
        Stage::Deploy | Stage::Restart => state.deploy(&repairs, &mut reserve).await,
    };
    let mut refused = false;
    match result {
        Ok(()) => {
            state.hold = None;
            state.held_ms = None;
            state.stopped = false;
        }
        // Nothing was started, so what this look read is read again after the resume.
        Err(error) if error.is::<paused::PausedByHand>() => return Err(error),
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
        if let Err(error) = save(&repairs, &gate, &settings, &before, &state, false) {
            if unreserved || state.stage == Stage::Trigger || gate.check(&repo.slug).is_ok() {
                return Err(error);
            }
            // The permission went while it worked: keep what it did meanwhile.
            if refused {
                state.hold = None;
                state.stopped = false;
            }
            state.stop(&repo.slug);
            save(&repairs, &gate, &settings, &before, &state, true)?;
        }
        if state.stage == Stage::Deployed {
            state.deployed(profile, repo, boss)?;
        }
    }
    Ok(())
}

/// Keeps `state` unless something else changed the flow since `before`, or its protected
/// repository may no longer be released. A `stopping` one is kept then too: it goes no further.
/// A pause by hand can be saved during a look: the look keeps it, and starts nothing more.
fn save(
    ctx: &repairs::Repairs<'_>,
    gate: &Gate<'_>,
    settings: &Settings,
    before: &Option<State>,
    state: &State,
    stopping: bool,
) -> Result<()> {
    let but_by_hand = |state: &Option<State>| {
        let mut state = state.clone();
        if let Some(state) = &mut state {
            state.pauses.by_hand = None;
        }
        state
    };
    let saved = Store::update(gate.dir(), ctx.repo, |store| {
        if !stopping {
            gate.check_kept(&ctx.repo.slug, store.release_permission.is_some())?;
        }
        // Taking the permission back or giving it again changes only the hold.
        let same = match (but_by_hand(&store.release_flow), but_by_hand(before)) {
            (Some(kept), Some(before)) if gate.protects(&ctx.repo.slug) => {
                kept.same_but_hold(&before)
            }
            (kept, before) => kept == before,
        };
        ensure!(
            same && (stopping
                || store.release_auto == *settings
                || before.as_ref().is_some_and(|s| s.drafting || s.submitting)),
            "automatic release settings or state changed"
        );
        let mut state = state.clone();
        state.pauses.by_hand = store
            .release_flow
            .as_ref()
            .and_then(|s| s.pauses.by_hand.clone());
        if state.pauses.by_hand.is_some() && state.starts_after(before.as_ref()) {
            return Err(paused::PausedByHand.into());
        }
        store.release_flow = Some(state.clone());
        Ok(state)
    })??;
    paused::audit_change(ctx.profile, ctx.repo, ctx.me, before.as_ref(), &saved);
    Ok(())
}
