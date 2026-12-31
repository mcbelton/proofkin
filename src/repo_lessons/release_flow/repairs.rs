//! What an automatic release does about a failure (#4743): it re-runs the failed jobs once. If
//! they fail again, it pauses the release and leaves the fix to Fix main first, through the open
//! `P0` issue of the same failure or one it opens, and goes on once the fix is in. After
//! [`MOST`] repairs, or a fix that fails, it needs its owner.
//!
//! The re-run and the issue are Fix main first's own ([`crate::fix_main::github`]). What can
//! fail and be repaired is here:
//!
//! - the checks of the version bump's pull request, whose branch takes the new main before the
//!   release goes on ([`Repairs::bump`]);
//! - main's required checks on the bump's merge commit, after which the release goes on with
//!   main's newest commit that still has its version and passes them all ([`Repairs::main`]);
//! - the workflow the release's tag starts, after which the fix goes out as the next patch
//!   version: a tag never moves ([`Repairs::tag`]). If that version fails there too, the release
//!   needs its owner.

use std::collections::BTreeMap;

use super::checks::{self, Verdict, pages};
use super::paused::{CheckAgain, Failed, Fixer, FixerKind, audit, fix_is_in};
use super::*;
use crate::fix_main::github::{self as fixes, OpenIssue, Rerun, Run};
use crate::fix_main::{self, P0};
use crate::github::{BranchUpdate, update_pull_branch};
use crate::outbound::code_span;
use crate::release_publish::{Prepared, Tagged};
use crate::repo_account::percent_encode;

/// The most repairs of one release.
const MOST: u32 = 2;

/// How long what GitHub was asked may take to show before it is asked again.
const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);

/// How long until main's commits are read again after none of them would do, unless main has a
/// newer one: each takes two reads or more.
const SEARCH_AGAIN: Duration = Duration::from_secs(5 * 60);

/// Where the repair is, apart from what the release's card says of it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Repair {
    /// When its last write to GitHub was reserved: it is saved before the write is made.
    write_ms: Option<u64>,
    reruns: Vec<Asked>,
    /// The run it was about to open an issue of. A look after a crash finds that issue.
    files: Option<u64>,
    /// The bump's head, or main's commit, that failed.
    failed_head: Option<String>,
    takes_main: Option<TakesMain>,
    /// The fix is on main, and the release looks for the commit to go on with.
    #[serde(skip_serializing_if = "Option::is_none")]
    finds_commit: Option<FindsCommit>,
    /// Main's newer commit that the release goes on with after a fix. A check skipped on it says
    /// nothing about the code it is to release, so its required checks must have run until its tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    chosen: Option<String>,
    /// The fix of the tag's workflow is on main, or its owner turned automatic releases off and on
    /// after it failed, and the next version is to take this one's place.
    #[serde(skip_serializing_if = "Option::is_none")]
    gives_way: Option<GivesWay>,
    /// The hold is about the tag's workflow, so looks go on: they write nothing twice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    watches_tag: bool,
    /// What failed at the tag's workflow and has no fix under way: turning automatic releases off
    /// and on then starts the next version.
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_tag: Option<String>,
    stuck: Option<Stuck>,
}

/// The failed jobs of attempt `attempt` of a run, which the release asked GitHub to re-run.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Asked {
    run: u64,
    attempt: u32,
    asked_ms: u64,
    /// GitHub took it.
    sent: bool,
    /// GitHub refused for good, so the failure stands.
    refused: bool,
}

/// The fix is on main, and the bump's branch takes it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct TakesMain {
    what: String,
    /// Main's commit once the fix was in.
    commit: Option<String>,
    asked_ms: Option<u64>,
    /// The head GitHub couldn't update, and why.
    refused: Option<(String, String)>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct FindsCommit {
    what: String,
    since_ms: Option<u64>,
    /// The commit whose checks it waits for, so that newer ones can't keep it waiting forever.
    waits_on: Option<String>,
    /// Main's commit when none would do, and when that was.
    none: Option<(String, u64)>,
    /// No fix is known to be in: the release needs its owner, who can put one on main.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    by_owner: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct GivesWay {
    what: String,
    /// When GitHub was last asked to put the note on the unfinished release.
    asked_ms: Option<u64>,
}

/// The fix failed, so the release needs its owner.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Stuck {
    what: String,
    why: String,
    issue: u64,
}

impl Repair {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The checks it was about are over: the pull request merged, or the commit is tagged.
    pub(super) fn over(&mut self) {
        *self = Self {
            write_ms: self.write_ms,
            ..Self::default()
        };
    }

    /// Whether this has a write to GitHub that `before` hasn't.
    pub(super) fn writes_after(&self, before: Option<&Self>) -> bool {
        self.write_ms.is_some() && self.write_ms != before.and_then(|b| b.write_ms)
    }

    /// The release waits for a fix: what was done about the failure so far is over.
    pub(super) fn waits(&mut self) {
        *self = Self {
            write_ms: self.write_ms,
            failed_head: self.failed_head.take(),
            chosen: self.chosen.take(),
            ..Self::default()
        };
    }

    /// The fix of `what`, which failed at `stage`, is on main.
    pub(super) fn fix_is_in(&mut self, stage: Stage, what: String) {
        match stage {
            Stage::Merge => {
                self.waits();
                self.takes_main = Some(TakesMain {
                    what,
                    ..TakesMain::default()
                });
            }
            Stage::Checks | Stage::Ready => {
                self.waits();
                self.finds_commit = Some(FindsCommit {
                    what,
                    ..FindsCommit::default()
                });
            }
            Stage::Publish => {
                self.waits();
                self.gives_way = Some(GivesWay {
                    what,
                    asked_ms: None,
                });
            }
            _ => {}
        }
    }

    /// What a release whose fix is in waits for, when that isn't what its stage does.
    pub(super) fn waits_for(&self) -> Option<&'static str> {
        if self.takes_main.is_some() {
            Some("the bump's pull request to take main with the fix")
        } else if self.finds_commit.is_some() {
            Some("a commit of main with the fix that passes the required workflows")
        } else {
            let gives_way = self.gives_way.as_ref();
            gives_way.map(|_| "the next version to take its place")
        }
    }

    /// Whether the boss's own re-run of `run` was asked for or runs, and hasn't ended.
    fn reruns(&self, run: &Run) -> bool {
        let mut asked = self.reruns.iter().filter(|asked| asked.run == run.id);
        asked.any(|asked| !asked.refused && run.attempt <= asked.attempt + 1)
    }
}

impl State {
    /// Saves, before a write to GitHub, that it is about to be made: a pause by hand saved since
    /// the look began stops it.
    pub(super) fn about_to_write(&mut self, reserve: Reserve<'_>) -> Result<()> {
        let last = self.pauses.repair.write_ms.unwrap_or_default();
        self.pauses.repair.write_ms = Some(now_ms().max(last + 1));
        reserve(self)
    }

    fn tried(&mut self, what: &str) {
        self.pauses.tried.push(crate::redact::redact(what).0);
    }

    fn bump_pull(&self) -> Result<u64> {
        let pull = self.pull_request.as_ref();
        Ok(pull.context("missing bump pull request")?.number)
    }

    /// The default branch, and the release's commit on it.
    fn main_commit(&self) -> Result<(&str, &str)> {
        let branch = self.branch.as_deref().context("missing default branch")?;
        let commit = self.commit.as_deref().context("missing merge commit")?;
        Ok((branch, commit))
    }

    /// Whether its hold is about the workflow its tag started, not about what that made.
    pub(super) fn watches_tag(&self) -> bool {
        let repair = &self.pauses.repair;
        self.stage == Stage::Publish && (repair.watches_tag || repair.stuck.is_some())
    }

    /// What failed at the workflow of its tag, when it needs its owner for that.
    pub(super) fn failed_tag(&self) -> Option<&str> {
        let held =
            self.stage == Stage::Publish && self.hold.is_some() && self.pauses.for_fix.is_none();
        let failed = self.pauses.repair.failed_tag.as_deref();
        failed.filter(|_| held)
    }

    fn failed_twice(&self, runs: &[Run]) -> Result<String> {
        let (_, at) = self.failed_at()?;
        Ok(format!(
            "{} failed on {at}, and its re-run didn't pass",
            names(runs)
        ))
    }

    fn next_version(&self) -> Result<String> {
        let version = self.version.as_deref().context("missing version")?;
        Ok(version.parse::<Version>()?.next_patch()?.to_string())
    }

    /// Where its checks failed, as an issue's title and as a sentence name it.
    fn failed_at(&self) -> Result<(String, String)> {
        if self.stage == Stage::Publish {
            let version = self.version.as_deref().context("missing version")?;
            return Ok(("its tag".to_owned(), format!("tag v{version}")));
        }
        if self.stage == Stage::Merge {
            let number = self.bump_pull()?;
            return Ok((
                format!("its version bump (#{number})"),
                format!("the version bump's pull request #{number}"),
            ));
        }
        let (branch, commit) = self.main_commit()?;
        Ok((
            format!("its commit {}", commit.get(..7).unwrap_or(commit)),
            format!("commit {commit} of {branch}"),
        ))
    }

    /// No issue is to fix `what`, so what its owner puts on main can: from now on the release
    /// also looks for a newer commit that would do.
    fn needs_its_owner(&mut self, what: &str, why: &str) -> String {
        if self.stage == Stage::Checks {
            self.pauses.repair.failed_head = None;
            self.pauses.repair.finds_commit = Some(FindsCommit {
                what: what.to_owned(),
                by_owner: true,
                ..FindsCommit::default()
            });
        }
        self.told(what, why)
    }

    fn told(&self, what: &str, why: &str) -> String {
        let mut told = format!("{what}. {why}");
        if !self.pauses.tried.is_empty() {
            told.push_str(&format!(". Tried: {}", self.pauses.tried.join("; ")));
        }
        crate::redact::redact(&told).0
    }
}

pub(super) type Reserve<'a> = &'a mut (dyn FnMut(&State) -> Result<()> + Send);

/// One look's way to what the repair reads and writes.
pub(super) struct Repairs<'a> {
    pub profile: &'a Profile,
    pub repo: &'a Repo,
    pub hub: &'a dyn Hub,
    pub api: &'a dyn GitHub,
    pub gate: &'a Gate<'a>,
    pub boss: &'a dyn Boss,
    pub me: &'a By,
}

/// What main's required checks, or the tag's workflow, let the release do.
pub(super) enum Main {
    Passed,
    /// They run, or it looks for the commit to go on with, which is saved before it is used. With
    /// the workflows its owner named that it waits for.
    Waits(Vec<String>),
    Failed(Failed),
}

/// The root package's version in the text of a `Cargo.toml`: none when no line there gives it.
fn package_version(manifest: &str) -> Option<&str> {
    let mut lines = manifest.lines().map(str::trim);
    lines.find(|line| line.split('#').next().map(str::trim) == Some("[package]"))?;
    lines
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (version, _) = value[1..].split_once(quote)?;
            (key.trim() == "version").then_some(version)
        })
}

/// GitHub closed it as fixed, not as unwanted or a duplicate.
fn fixed(issue: &OpenIssue) -> bool {
    !issue.open && matches!(issue.state_reason.as_deref(), None | Some("completed"))
}

fn names(runs: &[Run]) -> String {
    let names: Vec<_> = runs
        .iter()
        .map(|run| format!("{} (run {})", crate::runs::one_line(&run.workflow), run.id))
        .collect();
    names.join(" and ")
}

impl Repairs<'_> {
    pub(super) fn audit(&self, state: &State, words: &str) {
        let words = format!("{}: {words}", state.named(self.repo));
        audit(
            self.profile,
            self.repo,
            self.me,
            crate::redact::redact(&words).0,
        );
    }

    /// Looks at the checks of the bump's open pull request, at `head`. The failure the release
    /// must pause for, if there is one; an error needs the owner.
    pub(super) async fn bump(
        &self,
        state: &mut State,
        head: &str,
        reserve: Reserve<'_>,
    ) -> Result<Option<Failed>> {
        self.late_fix(state).await?;
        if state.pauses.repair.takes_main.is_some() && !self.take_main(state, head, reserve).await?
        {
            return Ok(None);
        }
        let again = state.pauses.check_again.is_some();
        let runs = self.runs(head).await?;
        let mut failed = Vec::new();
        for run in &runs {
            // Only a pass lets a check that must run again go on.
            let cancelled = run.completed() && run.conclusion.as_deref() == Some("cancelled");
            if (run.failed() || (again && cancelled))
                && self.failed_again(state, run, again, reserve).await?
            {
                failed.push(run.clone());
            }
        }
        if !failed.is_empty() {
            return self.failure(state, head, &failed, reserve).await.map(Some);
        }
        let passed = |run: &Run| {
            let ended = run.conclusion.as_deref();
            run.completed() && matches!(ended, Some("success" | "skipped" | "neutral"))
        };
        if !runs.is_empty() && runs.iter().all(passed) {
            self.passed(state);
        }
        // Nothing runs a cancelled one again, or approves one, but a person.
        let stands = |run: &&Run| {
            let reruns = again && run.conclusion.as_deref() == Some("cancelled");
            !passed(run) && !run.failed() && !reruns
        };
        if runs.iter().all(Run::completed)
            && let Some(run) = runs.iter().find(stands)
        {
            bail!(
                "{} on the version bump's pull request #{} ended {}, so it can't merge; run it \
                 again on GitHub",
                names(std::slice::from_ref(run)),
                state.bump_pull()?,
                run.conclusion.as_deref().unwrap_or("without a conclusion")
            );
        }
        Ok(None)
    }

    /// Looks at main's required checks on the release's commit. An error needs the owner.
    pub(super) async fn main(
        &self,
        state: &mut State,
        settings: &Settings,
        reserve: Reserve<'_>,
    ) -> Result<Main> {
        self.late_fix(state).await?;
        if state.pauses.repair.finds_commit.is_some() && !self.find_commit(state, settings).await? {
            return Ok(Main::Waits(Vec::new()));
        }
        let commit = state.main_commit()?.1.to_owned();
        let checks = self.verdict(state, settings, &commit).await?;
        if checks.green() {
            state.pauses.repair.finds_commit = None;
            self.passed(state);
            return Ok(Main::Passed);
        }
        if state.stage == Stage::Ready {
            state.go_back();
        }
        let again = state.pauses.check_again.is_some();
        let mut failed = Vec::new();
        let mut stands = Vec::new();
        let mut waits = checks.waits;
        for (row, why) in &checks.failed {
            let run = Run::of(row).context("GitHub didn't give the id of a failed run")?;
            // GitHub re-runs its failed jobs only once the others ended.
            if !run.completed() {
                continue;
            }
            let cancelled = run.conclusion.as_deref() == Some("cancelled");
            if !run.failed() && !(again && cancelled) {
                stands.push(why.as_str());
            } else if self.failed_again(state, &run, again, reserve).await? {
                failed.push(run);
            } else {
                let named = settings.workflows.iter();
                let named = named.filter(|name| checks::is_named(row, name));
                waits.extend(named.map(|name| format!("{name} (runs again)")));
            }
        }
        if !failed.is_empty() {
            let failed = self.failure(state, &commit, &failed, reserve).await?;
            return Ok(Main::Failed(failed));
        }
        ensure!(stands.is_empty(), "{}", stands.join("; "));
        let waited = Duration::from_millis(now_ms().saturating_sub(state.entered_ms));
        ensure!(
            checks.missing.is_empty() || waited < WAIT,
            "No run of {} on commit {commit} within {} minutes; run it on that commit or correct \
             the required workflows",
            checks.missing.join(", "),
            WAIT.as_secs() / 60
        );
        let failed = checks.failed.iter().map(|(run, _)| run);
        if failed
            .chain(&checks.running)
            .filter_map(Run::of)
            .any(|run| state.pauses.repair.reruns(&run))
        {
            state.hold = None;
            state.held_ms = None;
        }
        Ok(Main::Waits(waits))
    }

    /// Looks at the workflows the release's tag started. An error needs the owner, and the looks
    /// go on. It writes no tag.
    pub(super) async fn tag(&self, state: &mut State, reserve: Reserve<'_>) -> Result<Main> {
        let looked = self.tag_runs(state, reserve).await;
        match &looked {
            Err(_) => state.pauses.repair.watches_tag = true,
            Ok(Main::Passed) => {
                state.pauses.repair.watches_tag = false;
                state.hold = None;
                state.held_ms = None;
            }
            Ok(_) => {}
        }
        looked
    }

    async fn tag_runs(&self, state: &mut State, reserve: Reserve<'_>) -> Result<Main> {
        self.late_fix(state).await?;
        let Some(saved) = state.saved_tag(self.api, self.gate).await? else {
            return Ok(Main::Waits(Vec::new()));
        };
        let tagged = saved.tagged(self.api, self.gate);
        let rows = tagged.runs().await?;
        let runs: Vec<Run> = rows.iter().filter_map(Run::of).collect();
        if state.pauses.repair.gives_way.is_some() {
            let begun = state.pauses.succeeded_by.is_some();
            // A person can re-run it meanwhile, and then it can still publish this version.
            if !begun && runs.iter().any(|run| !run.completed()) {
                return Ok(Main::Waits(Vec::new()));
            }
            if begun || runs.is_empty() || !runs.iter().all(Run::passed) {
                return self.give_way(state, &saved, reserve).await;
            }
            state.pauses.repair.gives_way = None;
            self.audit(state, "its tag's workflow passed after all, so it goes on");
        }
        let mut failed = Vec::new();
        for run in runs.iter().filter(|run| run.failed()) {
            if self.failed_again(state, run, false, reserve).await? {
                failed.push(run.clone());
            }
        }
        if !failed.is_empty() {
            if state.pauses.repair.failed_tag.is_none() {
                self.unpublish(state, &tagged, reserve).await?;
                state.pauses.repair.failed_tag = Some(state.failed_twice(&failed)?);
            }
            let failed = self.failure(state, &saved.commit, &failed, reserve).await?;
            return Ok(Main::Failed(failed));
        }
        state.pauses.repair.failed_tag = None;
        let repair = &state.pauses.repair;
        let asked = repair.reruns.iter().map(|asked| asked.asked_ms).max();
        let since_ms = state.entered_ms.max(asked.unwrap_or_default());
        let waited = Duration::from_millis(now_ms().saturating_sub(since_ms));
        let required = crate::upgrade::attestation::WORKFLOW;
        // A run that was asked to run again can still show its failed attempt.
        if !runs.iter().any(Run::failed) && tagged.passed(&rows, WAIT, waited, Some(required))? {
            self.passed(state);
            return Ok(Main::Passed);
        }
        // A run on its first attempt hasn't failed yet.
        if runs.iter().any(|run| repair.reruns(run)) || runs.iter().all(|run| run.attempt == 1) {
            state.hold = None;
            state.held_ms = None;
        }
        Ok(Main::Waits(Vec::new()))
    }

    /// The workflow published the release before a later job of it failed: nobody should take that
    /// version as Latest while it is fixed.
    async fn unpublish(
        &self,
        state: &mut State,
        tagged: &Tagged<'_>,
        reserve: Reserve<'_>,
    ) -> Result<()> {
        let Some((id, release)) = tagged.release_if_any().await? else {
            return Ok(());
        };
        if release["draft"] != false {
            return Ok(());
        }
        state.about_to_write(reserve)?;
        tagged
            .make_draft(id)
            .await
            .context("making the release whose tag's workflow failed a draft")?;
        self.audit(
            state,
            "its tag's workflow failed after it published the release, which is a draft again",
        );
        Ok(())
    }

    /// The next patch version takes this one's place: this one's release stays a draft with a note
    /// that names it, and its tag stays where it is.
    async fn give_way(
        &self,
        state: &mut State,
        saved: &Prepared,
        reserve: Reserve<'_>,
    ) -> Result<Main> {
        let version = state.version.clone().context("missing version")?;
        let next = state.next_version()?;
        let note = format!(
            "**v{version} is unfinished and stays unpublished: its tag's workflow failed. \
             v{next} takes its place.**"
        );
        let mut gives = state.pauses.repair.gives_way.clone().unwrap_or_default();
        let tagged = saved.tagged(self.api, self.gate);
        let release = tagged.release_if_any().await?;
        let noted = release.as_ref().is_some_and(|(_, release)| {
            let body = release["body"].as_str();
            release["draft"] == true && body.is_some_and(|body| body.contains(&note))
        });
        if !noted {
            let waited = gives.asked_ms.map(|asked| now_ms().saturating_sub(asked));
            if waited.is_some_and(|ms| u128::from(ms) < ASK_AGAIN.as_millis()) {
                return Ok(Main::Waits(Vec::new()));
            }
            gives.asked_ms = Some(now_ms());
            state.pauses.repair.gives_way = Some(gives.clone());
            state.pauses.succeeded_by = Some(next.clone());
            state.about_to_write(reserve)?;
            tagged
                .leave_unpublished(release.as_ref(), &saved.title, &note)
                .await
                .with_context(|| {
                    format!("noting on the unfinished release v{version} that v{next} replaces it")
                })?;
            let words = format!("its release stays a draft, with a note that v{next} replaces it");
            self.audit(state, &words);
        }
        // Before the version changes: the release holds here while its notes can't be read.
        let (from, to) = (format!("v{version}"), format!("v{next}"));
        if crate::release_notes::carry_over(self.gate.dir(), self.repo, &from, &to)
            .with_context(|| format!("keeping the notes prepared for {from} for {to}"))?
        {
            self.audit(
                state,
                &format!("the notes prepared for it go out with {to}"),
            );
        }
        *state = state.successor(next, gives.what);
        Ok(Main::Waits(Vec::new()))
    }

    async fn verdict(&self, state: &State, settings: &Settings, commit: &str) -> Result<Verdict> {
        let (branch, had) = state.main_commit()?;
        // Only the bump's own merge commit may pass with a skipped check, as branch protection
        // allows.
        let protection = commit == had && state.pauses.repair.chosen.as_deref() != Some(commit);
        checks::verdict(self.hub, self.repo, settings, branch, commit, protection).await
    }

    /// Looks for main's newest commit that still has the release's version and passes every
    /// required check. Whether the release goes on with the commit it has; another one it chose
    /// is saved before it is used.
    async fn find_commit(&self, state: &mut State, settings: &Settings) -> Result<bool> {
        let (branch, had) = state.main_commit()?;
        let (branch, had) = (branch.to_owned(), had.to_owned());
        let version = state.version.clone().context("missing version")?;
        let mut finds = state.pauses.repair.finds_commit.clone().unwrap_or_default();
        let since_ms = *finds.since_ms.get_or_insert_with(now_ms);
        let waited = Duration::from_millis(now_ms().saturating_sub(since_ms));
        let in_time = finds.by_owner || waited < WAIT;
        let minutes = WAIT.as_secs() / 60;
        let mut commits = self.newer_commits(&branch, &had).await?;
        let Some(newest) = commits.first().cloned() else {
            let repair = &mut state.pauses.repair;
            repair.finds_commit = None;
            // The fix changed no commit, so only another run can show it.
            if repair.failed_head.take() == Some(had) {
                state.pauses.check_again = Some(CheckAgain {
                    stage: Stage::Checks,
                    what: finds.what,
                    since_ms: now_ms(),
                    fixed_by: None,
                    waits_for: String::new(),
                    after_fix: true,
                });
            }
            return Ok(true);
        };
        let just_read = finds.none.as_ref().is_some_and(|(head, at)| {
            *head == newest && u128::from(now_ms().saturating_sub(*at)) < SEARCH_AGAIN.as_millis()
        });
        if !just_read {
            commits.push(had.clone());
            let waited_on = |sha: &String| Some(sha) == finds.waits_on.as_ref();
            if let Some(at) = commits.iter().position(waited_on) {
                commits[..=at].rotate_right(1);
            }
            for commit in commits {
                if commit != had && self.version_at(&commit).await?.as_ref() != Some(&version) {
                    continue;
                }
                let checks = self.verdict(state, settings, &commit).await?;
                if !checks.failed.is_empty() || !checks.missing.is_empty() {
                    continue;
                }
                if !checks.running.is_empty() {
                    let why = format!(
                        "The fix is in, but {minutes} minutes later the required checks of commit \
                         {commit} of {branch} still run"
                    );
                    let why = state.told(&finds.what, &why);
                    finds.waits_on = Some(commit);
                    finds.none = None;
                    state.pauses.repair.finds_commit = Some(finds);
                    ensure!(in_time, "{why}");
                    return Ok(false);
                }
                state.pauses.repair.finds_commit = None;
                state.pauses.repair.failed_head = None;
                if commit == had {
                    return Ok(true);
                }
                let words = format!(
                    "goes on with commit {commit} of {branch} instead of {had}: it still has \
                     version {version} and passes every required check"
                );
                self.audit(state, &words);
                state.pauses.repair.chosen = Some(commit.clone());
                state.commit = Some(commit);
                state.enter(Stage::Checks);
                return Ok(false);
            }
            finds.waits_on = None;
            finds.none = Some((newest, now_ms()));
        }
        let why = format!(
            "The fix is in, but {minutes} minutes later no newer commit of {branch} has version \
             {version} and passes every required check"
        );
        let why = state.told(&finds.what, &why);
        // Once Fix main first is on, it can fix the failure of the commit the release has.
        let repairs =
            finds.by_owner && state.pauses.repairs < MOST && fix_main::on(&self.profile.reload()?);
        state.pauses.repair.finds_commit = Some(finds);
        ensure!(in_time, "{why}");
        Ok(repairs)
    }

    /// The commits `branch` itself got since `commit`, newest first: not those of the branches
    /// merged into it, whose checks ran elsewhere.
    async fn newer_commits(&self, branch: &str, commit: &str) -> Result<Vec<String>> {
        let encoded = percent_encode(branch);
        let sha = |row: &Value| row["sha"].as_str().map(str::to_owned);
        let mut parents = BTreeMap::new();
        let mut newer = Vec::new();
        let mut next = None;
        for page in 1..=10 {
            let path = format!(
                "repos/{}/commits?sha={encoded}&per_page=100&page={page}",
                self.repo.slug
            );
            let answer = self.hub.get(&path).await?;
            let rows = answer.as_array().context("missing commits of the branch")?;
            if page == 1 {
                next = rows.first().and_then(sha);
            }
            for row in rows {
                if let Some(of) = sha(row) {
                    parents.insert(of, sha(&row["parents"][0]));
                }
            }
            while let Some(at) = next.clone().filter(|at| at != commit)
                && let Some(parent) = parents.get(&at)
            {
                next = parent.clone();
                newer.push(at);
            }
            if next.as_deref() == Some(commit) {
                return Ok(newer);
            }
            if next.is_none() || rows.len() < 100 {
                break;
            }
        }
        bail!("could not follow {branch} on GitHub back to the release's commit {commit}")
    }

    async fn version_at(&self, commit: &str) -> Result<Option<String>> {
        let path = format!("repos/{}/contents/Cargo.toml?ref={commit}", self.repo.slug);
        let answer = self.hub.get(&path).await?;
        let encoded: String = answer["content"]
            .as_str()
            .with_context(|| format!("GitHub didn't give Cargo.toml of commit {commit}"))?
            .split_whitespace()
            .collect();
        let text = data_encoding::BASE64
            .decode(encoded.as_bytes())
            .with_context(|| format!("decoding Cargo.toml of commit {commit}"))?;
        Ok(package_version(&String::from_utf8_lossy(&text)).map(str::to_owned))
    }

    /// The newest run of each workflow on `head`, for each event that starts it.
    async fn runs(&self, head: &str) -> Result<Vec<Run>> {
        let path = format!("repos/{}/actions/runs?head_sha={head}", self.repo.slug);
        let mut newest = BTreeMap::new();
        for run in pages(self.hub, &path, "workflow_runs").await? {
            let Some(run) = Run::of(&run) else { continue };
            if run.head_sha != head || !matches!(run.event.as_str(), "pull_request" | "push") {
                continue;
            }
            let of = (run.workflow_id, run.event.clone());
            if newest.get(&of).is_none_or(|known: &Run| known.id < run.id) {
                newest.insert(of, run);
            }
        }
        Ok(newest.into_values().collect())
    }

    /// Whether `run`, which failed, already had its one re-run; else has GitHub re-run it.
    /// `again`: its failure is known, and it must run once more after a resume by hand.
    async fn failed_again(
        &self,
        state: &mut State,
        run: &Run,
        again: bool,
        reserve: Reserve<'_>,
    ) -> Result<bool> {
        let slug = &self.repo.slug;
        let of = names(std::slice::from_ref(run));
        let lost = state.pauses.repair.reruns.iter_mut().find(|asked| {
            asked.run == run.id && asked.attempt < run.attempt && !asked.sent && !asked.refused
        });
        if let Some(asked) = lost {
            // GitHub took it, though its answer was lost.
            asked.sent = true;
            state.pauses.failed_jobs_rerun |= !again;
            let words = format!("re-ran the failed jobs of {of}");
            state.tried(&words);
            self.audit(state, &words);
            return Ok(true);
        }
        let reruns = &state.pauses.repair.reruns;
        let asked = reruns.iter().position(|asked| asked.run == run.id);
        if let Some(asked) = asked.map(|at| &reruns[at]) {
            if asked.refused || asked.attempt < run.attempt {
                return Ok(true);
            }
            let waited = now_ms().saturating_sub(asked.asked_ms);
            if asked.sent && u128::from(waited) < ASK_AGAIN.as_millis() {
                return Ok(false);
            }
        } else if !again
            && fixes::failed_attempt(self.api, slug, run, &[])
                .await?
                .is_some_and(|first| first < run.attempt)
        {
            return Ok(true);
        }
        let known = asked.is_some_and(|at| reruns[at].sent);
        let at = asked.unwrap_or(reruns.len());
        self.gate.confirm(self.api, slug).await?;
        let reruns = &mut state.pauses.repair.reruns;
        let ask = Asked {
            run: run.id,
            attempt: run.attempt,
            asked_ms: now_ms(),
            sent: false,
            refused: false,
        };
        match reruns.get_mut(at) {
            Some(old) => *old = ask,
            None => reruns.push(ask),
        }
        state.about_to_write(reserve)?;
        let answer = fixes::rerun_once(self.api, slug, run).await?;
        let asked = &mut state.pauses.repair.reruns[at];
        let words = match &answer {
            Rerun::Started => format!("re-ran the failed jobs of {of}"),
            Rerun::AlreadyRunning => format!("the failed jobs of {of} were already running again"),
            Rerun::Refused(why) => format!("GitHub didn't re-run the failed jobs of {of}: {why}"),
        };
        asked.refused = matches!(answer, Rerun::Refused(_));
        asked.sent = !asked.refused;
        let refused = asked.refused;
        if !again {
            state.pauses.failed_jobs_rerun = true;
        }
        if !known {
            state.tried(&words);
            self.audit(state, &words);
        }
        Ok(refused)
    }

    /// Every check passed.
    fn passed(&self, state: &mut State) {
        let again = state.pauses.check_again.take().is_some();
        let repair = &mut state.pauses.repair;
        repair.files = None;
        let stuck = repair.stuck.take().is_some();
        let rerun = !std::mem::take(&mut repair.reruns).is_empty();
        if again {
            self.audit(
                state,
                "the failed check ran again and passed, so it goes on",
            );
        } else if stuck || rerun {
            self.audit(state, "what failed passed on its re-run, so it goes on");
        }
    }

    /// `runs` failed, and failed again when re-run.
    async fn failure(
        &self,
        state: &mut State,
        head: &str,
        runs: &[Run],
        reserve: Reserve<'_>,
    ) -> Result<Failed> {
        if let Some(check) = state.pauses.check_again.clone()
            && !check.after_fix
            && check.fixed_by.is_some()
        {
            let words = "the failed check ran again without the fix, and failed again";
            state.tried(words);
            self.audit(state, words);
            state.pauses.repair.failed_head = Some(head.to_owned());
            return Ok(Failed {
                what: check.what,
                fixed_by: check.fixed_by,
                waits_for: check.waits_for,
                failed_jobs_rerun: state.pauses.failed_jobs_rerun,
                repairs: state.pauses.repairs,
                tried: state.pauses.tried.clone(),
            });
        }
        if let Some(stuck) = &state.pauses.repair.stuck {
            bail!("{}", stuck.why);
        }
        let what = state.failed_twice(runs)?;
        if state.stage == Stage::Publish
            && let Some(old) = &state.pauses.replaces
        {
            let replaced = state.pauses.replaced.as_ref();
            let (failed, tried) = replaced.map_or_else(Default::default, |replaced| {
                (replaced.what.as_str(), replaced.tried.join("; "))
            });
            let why = format!(
                "It takes the place of v{old}, whose tag's workflow failed too ({failed}), so \
                 Proofkin starts no further fix or version. Tried for v{old}: {tried}"
            );
            bail!("{}", state.told(&what, &why));
        }
        if state.pauses.repairs >= MOST {
            let why = format!("{MOST} repairs of this release didn't get it through");
            bail!("{}", state.needs_its_owner(&what, &why));
        }
        let current = self.profile.reload()?;
        if !fix_main::on(&current) {
            let why = "Fix main first is off, so nothing plans the fix";
            bail!("{}", state.needs_its_owner(&what, why));
        }
        let issue = self.issue(state, runs, reserve).await?;
        let repairs = state.pauses.repairs + 1;
        state.tried(&format!(
            "repair {repairs}: issue #{}, which Fix main first plans",
            issue.number
        ));
        state.pauses.repair.failed_head = Some(head.to_owned());
        let mut waits_for = format!("the fix of issue #{} on main", issue.number);
        if state.stage == Stage::Publish {
            waits_for.push_str(&format!(", which goes out as v{}", state.next_version()?));
        }
        Ok(Failed {
            what,
            waits_for,
            fixed_by: Some(Fixer {
                kind: FixerKind::Issue,
                number: issue.number,
                url: Some(issue.url),
            }),
            failed_jobs_rerun: true,
            repairs,
            tried: state.pauses.tried.clone(),
        })
    }

    /// The open `P0` issue of the same failure, which Fix main first plans; else a new one.
    async fn issue(
        &self,
        state: &mut State,
        runs: &[Run],
        reserve: Reserve<'_>,
    ) -> Result<OpenIssue> {
        let slug = &self.repo.slug;
        let mut failed = Vec::new();
        for run in runs {
            failed.push((run, self.failed_jobs(run.id).await?));
        }
        let taken = fix_main::State::load(self.profile)?;
        let files = state.pauses.repair.files;
        let mut open = Vec::new();
        for issue in fixes::open_with(self.api, slug, P0).await? {
            let Some(run) = fix_main::run_of_repo_named(&issue.body, slug) else {
                continue;
            };
            // Fix main first plans no other: anyone can write an issue.
            if issue.bot
                || taken.took(slug, issue.number)
                || (files == Some(run) && fixes::is_mine(self.api, &issue).await?)
            {
                open.push((run, issue));
            }
        }
        let mut same = open
            .iter()
            .find(|(run, _)| runs.iter().any(|failed| failed.id == *run));
        for known in &open {
            if same.is_some() {
                break;
            }
            let Some(run) = fixes::run_if_any(self.api, slug, known.0).await? else {
                continue;
            };
            let of = failed
                .iter()
                .filter(|(f, _)| f.workflow_id == run.workflow_id);
            let jobs: Vec<_> = of.flat_map(|(_, jobs)| jobs).collect();
            if !jobs.is_empty() {
                let theirs = self.failed_jobs(run.id).await?;
                same = theirs
                    .iter()
                    .any(|job| jobs.contains(&job))
                    .then_some(known);
            }
        }
        if let Some((_, issue)) = same {
            let words = format!("uses open issue #{} for the same failure", issue.number);
            self.audit(state, &words);
            return Ok(issue.clone());
        }
        let first = runs.first().context("no failed run")?;
        let span = |text: &str| code_span(&crate::runs::one_line(text), 0);
        let version = state.version.as_deref().context("missing version")?;
        let (short, at) = state.failed_at()?;
        let title = format!(
            "Release v{version}: {} fails on {short}",
            span(&first.workflow)
        );
        let mut body = format!(
            "The automatic release of v{version} waits for this fix. These checks failed on {at}, \
             and failed again when re-run:\n\n"
        );
        for (run, jobs) in &failed {
            let jobs: Vec<_> = jobs.iter().map(|job| span(job)).collect();
            body.push_str(&format!(
                "- {}: https://{}/{slug}/actions/runs/{}",
                span(&run.workflow),
                self.repo.host,
                run.id
            ));
            if !jobs.is_empty() {
                body.push_str(&format!(" (failed jobs: {})", jobs.join(", ")));
            }
            body.push('\n');
        }
        let then = match state.stage {
            Stage::Merge => "The release's branch takes that branch afterwards, so don't change \
                             the bump's branch or pull request."
                .to_owned(),
            Stage::Publish => format!(
                "The fix then goes out as v{}, which Proofkin releases by itself: don't change \
                 the version, and don't move or delete tag v{version}.",
                state.next_version()?
            ),
            _ => format!(
                "The release then goes on with that branch's newest commit that still has version \
                 {version} and passes every required check, so don't change the version."
            ),
        };
        body.push_str(&format!("\nFix it on the default branch. {then}\n"));
        self.gate.confirm(self.api, slug).await?;
        state.pauses.repair.files = Some(first.id);
        state.about_to_write(reserve)?;
        let body = crate::redact::redact(&body).0;
        let issue = fixes::open_p0(self.api, slug, &title, &body).await?;
        self.audit(state, &format!("opened issue #{} to fix it", issue.number));
        Ok(issue)
    }

    async fn failed_jobs(&self, run: u64) -> Result<Vec<String>> {
        let (jobs, _) = fixes::jobs(self.api, &self.repo.slug, run).await?;
        let failed = jobs.into_iter().filter(|job| job.failed());
        Ok(failed.map(|job| job.name).collect())
    }

    /// Whether the bump's branch has the main the fix is in. Until then it has GitHub merge main
    /// into it.
    async fn take_main(&self, state: &mut State, head: &str, reserve: Reserve<'_>) -> Result<bool> {
        let slug = &self.repo.slug;
        let number = state.bump_pull()?;
        let mut takes = state.pauses.repair.takes_main.clone().unwrap_or_default();
        let commit = match &takes.commit {
            Some(commit) => commit.clone(),
            None => {
                let branch = state.branch.as_deref().context("missing default branch")?;
                let path = format!("repos/{slug}/git/ref/heads/{branch}");
                let main = self.api.rest("GET", &path, None).await?;
                let commit = main["object"]["sha"]
                    .as_str()
                    .context("GitHub didn't give the default branch's commit")?
                    .to_owned();
                takes.commit = Some(commit.clone());
                state.pauses.repair.takes_main = Some(takes.clone());
                commit
            }
        };
        if head == commit || fixes::comes_after(self.api, slug, &commit, head).await? {
            let repair = &mut state.pauses.repair;
            repair.takes_main = None;
            // The fix changed no commit the bump lacked, so only another run can show it.
            if repair.failed_head.take().as_deref() == Some(head) {
                state.pauses.check_again = Some(CheckAgain {
                    stage: Stage::Merge,
                    what: takes.what,
                    since_ms: now_ms(),
                    fixed_by: None,
                    waits_for: String::new(),
                    after_fix: true,
                });
            }
            let words = format!("the branch of pull request #{number} has main with the fix");
            self.audit(state, &words);
            return Ok(true);
        }
        if let Some((refused, why)) = &takes.refused
            && refused == head
        {
            bail!("{why}");
        }
        let waited = takes.asked_ms.map(|asked| now_ms().saturating_sub(asked));
        if waited.is_some_and(|ms| u128::from(ms) < ASK_AGAIN.as_millis()) {
            return Ok(false);
        }
        self.gate.confirm(self.api, slug).await?;
        takes.asked_ms = Some(now_ms());
        takes.refused = None;
        state.pauses.repair.takes_main = Some(takes.clone());
        state.about_to_write(reserve)?;
        let asked = update_pull_branch(self.api, slug, number, head).await;
        let refused = match &asked {
            Ok(BranchUpdate::Updated) => {
                let words = format!("the branch of pull request #{number} takes main with the fix");
                self.audit(state, &words);
                return Ok(false);
            }
            Ok(BranchUpdate::HeadMoved) | Err(_) => None,
            Ok(BranchUpdate::Conflict) => Some("it conflicts with main"),
            Ok(BranchUpdate::HeadGone) => Some("its branch is gone"),
        };
        takes.asked_ms = None;
        takes.refused = refused.map(|why| {
            let why = format!(
                "the fix is on main, but the branch of the version bump's pull request \
                 #{number} can't take it: {why}"
            );
            (head.to_owned(), state.told(&takes.what, &why))
        });
        let why = takes.refused.as_ref().map(|(_, why)| why.clone());
        state.pauses.repair.takes_main = Some(takes);
        asked.context("bringing the version bump's branch up to date with the fix")?;
        match why {
            Some(why) => bail!("{why}"),
            None => Ok(false),
        }
    }

    /// The issue whose fix had failed is fixed after all.
    async fn late_fix(&self, state: &mut State) -> Result<()> {
        let Some(stuck) = state.pauses.repair.stuck.clone() else {
            return Ok(());
        };
        if fixed(&fixes::issue(self.api, &self.repo.slug, stuck.issue).await?) {
            state.pauses.repair.fix_is_in(state.stage, stuck.what);
            state.pauses.failed_jobs_rerun = false;
            state.hold = None;
            state.held_ms = None;
            self.audit(state, &format!("issue #{} is fixed after all", stuck.issue));
        }
        Ok(())
    }

    /// Looks whether the fix a paused release waits for is in, or failed. It only reads GitHub,
    /// so it goes on while the release is also paused by hand.
    pub(super) async fn watch(&self, state: &State) -> Result<()> {
        let Some(fix) = &state.pauses.for_fix else {
            return Ok(());
        };
        if state.stage == Stage::Merge && self.bump_ended(state).await? {
            return Ok(());
        }
        let Some(by) = &fix.fixed_by else {
            return Ok(());
        };
        if by.kind != FixerKind::Issue {
            return Ok(());
        }
        let slug = &self.repo.slug;
        // Read the plan first: it ends after its pull request closed the issue.
        let fixes_it = fix_main::State::load(self.profile)?;
        let plan = fixes_it.plan_for(slug, by.number);
        // Still open once that other plan ends, the issue gets a plan of its own.
        let joins = fixes_it.joins_another(slug, by.number);
        let ended = match plan {
            Some(plan) => self.boss.progress(&plan.run)?.is_some_and(|p| p.ended),
            None => false,
        };
        let issue = fixes::issue(self.api, slug, by.number).await?;
        if fixed(&issue) {
            return fix_is_in(self.profile, self.repo, self.me);
        }
        let why = if !issue.open {
            format!("issue #{} was closed without a fix", by.number)
        } else if let Some(plan) = plan.filter(|_| ended && !joins) {
            format!(
                "plan {} ended, and issue #{} it was to fix is still open",
                plan.plan, by.number
            )
        } else if (plan.is_none() || ended) && !fix_main::on(&self.profile.reload()?) {
            format!(
                "Fix main first is off, so nothing plans the fix of issue #{}",
                by.number
            )
        } else {
            return Ok(());
        };
        self.fix_failed(by, &why)
    }

    /// Whether a person merged or closed the bump's pull request while its failure was being
    /// fixed. No fix can bring that release on any more, so that pause ends: the next look goes on
    /// from the merge commit, whose own checks must pass, or needs the owner.
    async fn bump_ended(&self, state: &State) -> Result<bool> {
        let number = state.bump_pull()?;
        let path = format!("repos/{}/pulls/{number}", self.repo.slug);
        let pull = self.hub.get(&path).await?;
        let how = if pull["merged"] == true {
            "merged"
        } else if pull["state"] == "closed" {
            "closed without merging"
        } else {
            return Ok(false);
        };
        let ended = Store::update(&self.profile.dir, self.repo, |store| {
            let flow = store.release_flow.as_mut()?;
            (flow.stage == Stage::Merge && flow.pull_request == state.pull_request)
                .then(|| flow.pauses.for_fix.take())
                .flatten()
        })?;
        if ended.is_some() {
            let words = format!(
                "no longer paused for a fix: its version bump's pull request #{number} was {how}"
            );
            self.audit(state, &words);
        }
        Ok(true)
    }

    /// The fix failed: that pause ends, and the release needs its owner. One by hand stays.
    fn fix_failed(&self, by: &Fixer, why: &str) -> Result<()> {
        let now = Store::update(&self.profile.dir, self.repo, |store| {
            let flow = store.release_flow.as_mut()?;
            let fix = flow
                .pauses
                .for_fix
                .take_if(|fix| fix.fixed_by.as_ref() == Some(by))?;
            flow.tried(why);
            let why = flow.told(&fix.what, "Its fix failed");
            flow.hold = Some(why.clone());
            flow.held_ms = Some(now_ms());
            if flow.stage == Stage::Publish {
                flow.pauses.repair.failed_tag = Some(fix.what.clone());
            }
            flow.pauses.repair.stuck = Some(Stuck {
                what: fix.what,
                why: why.clone(),
                issue: by.number,
            });
            Some((flow.clone(), why))
        })?;
        if let Some((state, why)) = now {
            self.audit(&state, &format!("no longer paused for a fix: {why}"));
        }
        Ok(())
    }
}
