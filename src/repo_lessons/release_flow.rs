//! One automatic release at a time, checkpointed with the linked repository's settings.

use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Store;
use super::release_auto::{Settings, Trigger};
use crate::Profile;
use crate::check_history::now_ms;
use crate::github::{Repo, RepoStore};
use crate::plan::{Plan, ReleaseBump, Target};
use crate::plan_draft::Ask;
use crate::pulls::approvals::Hub;
use crate::pulls::retry::PullRef;
use crate::release_publish::GitHub;
use crate::repo_account::RepoRef;
use crate::tracker::Api;
use crate::upgrade::Version;

mod checks;
mod publish;
#[cfg(test)]
mod tests;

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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct State {
    pub stage: Stage,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication: Option<publish::Publication>,
    drafting: bool,
    submitting: bool,
    scheduled_from_ms: u64,
}

pub(crate) struct Progress {
    pub plan: u64,
    pub pull: Option<PullRef>,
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
    async fn draft(&self, ask: Ask) -> Result<String>;
    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64>;
    fn progress(&self, run: &str) -> Result<Option<Progress>>;
    async fn upgrade_file(&self, name: &str, url: &str) -> Result<Vec<u8>>;
    fn attest(&self, repo: &str, bundles: &[u8]) -> Result<crate::upgrade::attestation::Attested>;
    fn running(&self, repo: &Repo) -> Result<Version>;
    async fn upgrade(
        &self,
        version: Version,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()>;
}

pub(crate) fn read(profile: &Profile, repo: &Repo) -> Result<Option<State>> {
    Ok(Store::read(&profile.dir, repo)?.release_flow)
}

/// The ordinary Latest poll must leave this release to its own verification and deploy.
pub(crate) fn manages(profile: &Profile, source: &str, version: Version) -> Result<bool> {
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        if repo.host.eq_ignore_ascii_case("github.com") && repo.slug.eq_ignore_ascii_case(source) {
            let store = Store::read(&profile.dir, &repo)?;
            if store.release_auto.enabled
                && let Some(state) = store.release_flow
                && state.publication.is_some()
                && state.version == Some(version.to_string())
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The live snapshot needs the hold and its destination, not a copy of the plan.
pub(crate) fn cards(profile: &Profile) -> Result<Vec<Value>> {
    let mut cards = Vec::new();
    for repo in RepoStore::load(&profile.repos_path())?.repos {
        let store = Store::read(&profile.dir, &repo)?;
        if store.release_auto.enabled
            && let Some(s) = store.release_flow
        {
            cards.push(json!({
                "folder":repo.name, "repo":repo.slug, "stage":s.stage, "entered_ms":s.entered_ms,
                "version":s.version, "plan_id":s.plan_id, "run":s.run, "pull_request":s.pull_request,
                "commit":s.commit, "hold":s.hold, "held_ms":s.held_ms,
            }));
        }
    }
    Ok(cards)
}

impl State {
    pub(super) fn waiting_for_trigger() -> Self {
        let now = now_ms();
        Self {
            stage: Stage::Trigger,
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
            publication: None,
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
    }

    /// Only the owner re-arms a failed publication. Each write already attempted
    /// advanced the checkpoint, so this never re-tags, re-edits or re-installs.
    pub(super) fn resume_publication(&mut self) {
        if matches!(self.stage, Stage::Publish | Stage::Verify | Stage::Deploy) {
            self.hold = None;
            self.held_ms = None;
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

    async fn trigger(&mut self, api: &dyn Api, repo: &Repo, trigger: &Trigger) -> Result<()> {
        let now = now_ms();
        if self.stage == Stage::Trigger && !self.due(trigger, now)? {
            return Ok(());
        }
        let (notes, signals) = crate::release_notes::batch(api, &repo.slug, None).await?;
        ensure!(
            notes.repo.eq_ignore_ascii_case(&repo.slug),
            "repository changed"
        );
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
            Trigger::AfterSet => signals.completed_set,
            Trigger::Schedule(_) => {
                self.scheduled_from_ms = now;
                count > 0
            }
        };
        if met {
            self.version = Some(old.next_patch()?.to_string());
            self.since = Some(notes.since);
            self.branch = Some(notes.branch);
            self.enter(Stage::Bump);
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
            if let Some(pull) = progress.pull {
                ensure!(
                    pull.in_repo(&repo.host, &repo.slug),
                    "the bump pull request is not in {}",
                    repo.slug
                );
                self.pull_request = Some(pull);
                self.enter(Stage::Merge);
            }
        } else {
            ensure!(
                self.plan_id.is_none() && !self.submitting,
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

    async fn merge(&mut self, hub: &dyn Hub, repo: &Repo) -> Result<()> {
        let number = self
            .pull_request
            .as_ref()
            .context("missing bump pull request")?
            .number;
        let pr = hub
            .get(&format!("repos/{}/pulls/{number}", repo.slug))
            .await?;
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
            self.enter(Stage::Checks);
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
    crate::release_publish::check_target(&repo.slug)?;
    let mut before = store.release_flow;
    let mut state = before.clone().unwrap_or_else(State::waiting_for_trigger);
    let reserve = |reserved: &State| -> Result<()> {
        save(profile, repo, &settings, &before, reserved)?;
        before = Some(reserved.clone());
        Ok(())
    };
    let result = match state.stage {
        Stage::Trigger | Stage::Deployed => state.trigger(github, repo, &settings.trigger).await,
        Stage::Bump if state.plan.is_none() => {
            if state.drafting {
                if state.hold.is_some() {
                    return Ok(());
                }
                Err(anyhow::anyhow!(
                    "release drafting was interrupted; check the bump with the owner"
                ))
            } else {
                // Reserve the model call durably. A crash cannot cause a second draft.
                state.drafting = true;
                save(profile, repo, &settings, &before, &state)?;
                before = Some(state.clone());
                state.draft(repo, boss).await
            }
        }
        Stage::Bump => state.bump(repo, boss, reserve).await,
        Stage::Merge => state.merge(github, repo).await,
        Stage::Checks | Stage::Ready => {
            // A restart, a rerun or a settings change can invalidate a saved green result.
            match checks::green(github, repo, &settings, &state).await {
                Ok(true) if state.stage == Stage::Ready => state.tag(github, repo, reserve).await,
                Ok(true) => {
                    state.enter(Stage::Ready);
                    Ok(())
                }
                pending => {
                    if state.stage == Stage::Ready {
                        state.enter(Stage::Checks);
                    }
                    if matches!(pending, Ok(false)) && state.hold.is_some() {
                        return Ok(());
                    }
                    pending.map(|_| ())
                }
            }
        }
        Stage::Publish | Stage::Verify | Stage::Deploy if state.hold.is_some() => return Ok(()),
        Stage::Publish => state.publish(github, reserve).await,
        Stage::Verify => state.verify(github, boss).await,
        Stage::Deploy | Stage::Restart => state.deploy(repo, boss, reserve).await,
    };
    match result {
        Ok(()) => {
            state.hold = None;
            state.held_ms = None;
        }
        Err(error) => {
            state.hold = Some(crate::redact::redact(&format!("{error:#}")).0);
            state.held_ms.get_or_insert_with(now_ms);
        }
    }
    if before.as_ref() != Some(&state) {
        save(profile, repo, &settings, &before, &state)?;
    }
    Ok(())
}

fn save(
    profile: &Profile,
    repo: &Repo,
    settings: &Settings,
    before: &Option<State>,
    state: &State,
) -> Result<()> {
    Store::update(&profile.dir, repo, |store| {
        ensure!(
            store.release_flow == *before
                && (store.release_auto == *settings
                    || before.as_ref().is_some_and(|s| s.drafting || s.submitting)),
            "automatic release settings or state changed"
        );
        store.release_flow = Some(state.clone());
        Ok(())
    })?
}
