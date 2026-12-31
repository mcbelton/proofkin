//! The merge queue's batches on Azure Repos (#1894), as on GitHub (#1174): the boss tests ready
//! pull requests together on a batch branch (`proofkin/queue/<n>`), with the account its owner
//! connected the repository to.
//!
//! - It builds the branch from the base branch with each pull request merged in, in queue
//!   order: each merge is a commit Azure DevOps makes on the one before (its merges API, as when
//!   the boss merges the base into a queued pull request's branch), and the branch is made at
//!   the last (its refs API). A branch of that name left from before goes first, and the branch
//!   goes once the batch ends.
//! - Azure DevOps runs build validations only on pull requests, so the boss runs them on the
//!   batch branch itself: it queues a build of the pipeline of each required build validation
//!   of the base branch's policies on the branch, at its head (`az pipelines build queue`), as
//!   Azure DevOps queues one on a pull request into the base branch, and follows those builds
//!   (`az pipelines build show`, as a merged pull request's evidence reads its builds).
//! - CI runs on batch branches once the repository's default branch has a required build
//!   validation. Without one, or once Azure Pipelines refuses to queue a build, the
//!   repository's pull requests merge one at a time, and their cards say why.

use super::*;
use crate::plan::merge_queue::BATCH_BRANCHES;

impl AzureRepos {
    /// The base branch of pull request `number`, which a merge queue batch is built on.
    pub(super) async fn pull_base(&self, number: u64) -> Result<PullBase> {
        let pr = self.show(number).await?;
        self.live_base(&pr).await
    }

    /// Why CI doesn't run on the repository's batch branches, and what to add, as its default
    /// branch's policies say: none once a required build validation there names a pipeline,
    /// which the boss runs on a batch branch (see [`Self::start_batch_ci`]).
    pub(super) async fn batch_trigger_missing(&self) -> Result<Option<String>> {
        let (branch, configs) =
            policies_of_branch(&self.cli, &self.azure, &self.account, &self.token, None).await?;
        Ok(build_validations(&configs)?
            .is_empty()
            .then(|| no_build_validation(&branch)))
    }

    /// Builds batch branch `branch`, as [`GithubCredentials::build_batch`] builds one on
    /// GitHub: from `base_head`, with each of `heads` (pull request numbers and heads, in
    /// order) merged in with a merge commit Azure DevOps makes on the one before, as the
    /// account; then it makes the branch at the last. A branch of that name left from before
    /// goes first. When a pull request conflicts with the base and those merged in before it,
    /// it makes no branch. Each write asks `may_write` first.
    pub(super) async fn build_batch(
        &self,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
        may_write: &crate::pulls::MayWrite<'_>,
    ) -> Result<BatchBuild> {
        batch_branch(branch)?;
        may_write()?;
        self.delete_batch_branch(branch).await?;
        let mut head = base_head.to_owned();
        for (index, (number, merged)) in heads.iter().enumerate() {
            may_write()?;
            let comment = format!("Merge pull request {number} into {branch}");
            let made = self
                .merge_commits([&head, merged], &comment)
                .await
                .with_context(|| format!("merging pull request {number} into the batch branch"))?;
            match made {
                Some(commit) => head = commit,
                None => return Ok(BatchBuild::Conflict(index)),
            }
        }
        may_write()?;
        match self.update_branch_ref(branch, NO_COMMIT, &head).await? {
            RefUpdate::Done => Ok(BatchBuild::Built(head)),
            RefUpdate::Stale => bail!("{branch} was made meanwhile"),
            RefUpdate::Refused(said) => bail!("Azure DevOps didn't make {branch}: {said}"),
        }
    }

    /// Deletes batch branch `branch`, if it is there, from the commit it is at.
    pub(super) async fn delete_batch_branch(&self, branch: &str) -> Result<()> {
        batch_branch(branch)?;
        let Some(tip) = self.branch_tip(branch).await? else {
            return Ok(());
        };
        match self.update_branch_ref(branch, &tip, NO_COMMIT).await? {
            RefUpdate::Done => Ok(()),
            RefUpdate::Stale => bail!("{branch} moved while the boss deleted it"),
            RefUpdate::Refused(said) => bail!("Azure DevOps didn't delete {branch}: {said}"),
        }
    }

    /// Starts CI on `head`, the head of batch branch `branch` built on base branch `base`: it
    /// queues a build of the pipeline of each required build validation of `base`'s policies
    /// on the batch branch at `head`, as Azure DevOps queues one on a pull request into
    /// `base`. Without one, or once Azure Pipelines refuses to queue one, CI doesn't run
    /// there: why.
    pub(super) async fn start_batch_ci(
        &self,
        base: &str,
        branch: &str,
        head: &str,
    ) -> Result<BatchCi> {
        batch_branch(branch)?;
        let (_, configs) = policies_of_branch(
            &self.cli,
            &self.azure,
            &self.account,
            &self.token,
            Some(base),
        )
        .await
        .with_context(|| format!("reading the branch policies of {base}"))?;
        let pipelines = build_validations(&configs)?;
        if pipelines.is_empty() {
            return Ok(BatchCi::Missing(no_build_validation(base)));
        }
        let mut queued = Vec::new();
        for (name, pipeline) in pipelines {
            match self.queue_build(pipeline, branch, head).await {
                Ok(id) => queued.push((name, id)),
                Err(error) => {
                    return Ok(BatchCi::Missing(format!(
                        "CI doesn't run on batch branches: the boss couldn't queue `{name}` on \
                         one: {}",
                        plain(&format!("{error:#}"))
                    )));
                }
            }
        }
        Ok(BatchCi::Queued(queued))
    }

    /// Queues a build of pipeline `pipeline` on branch `branch` at commit `head`
    /// (`az pipelines build queue`): its ID.
    async fn queue_build(&self, pipeline: u64, branch: &str, head: &str) -> Result<NonZeroU64> {
        let pipeline = format!("--definition-id={pipeline}");
        let branch = format!("--branch=refs/heads/{branch}");
        let commit = format!("--commit-id={head}");
        let build = self
            .az(&[
                "pipelines",
                "build",
                "queue",
                &pipeline,
                &branch,
                &commit,
                &self.organization(),
                &self.project(),
                "--output",
                "json",
            ])
            .await?;
        build["id"]
            .as_u64()
            .and_then(NonZeroU64::new)
            .context("Azure Pipelines didn't number the build it queued")
    }

    /// What CI says about `head`, the head of batch branch `branch`: how the builds the boss
    /// queued there (`ci`) stand, each confirmed a build of the branch at `head`
    /// (`az pipelines build show`). It failed once one failed or was canceled, and passed once
    /// each succeeded, partly too, as a build validation passes then; until then it is pending.
    pub(super) async fn batch_checks(
        &self,
        branch: &str,
        head: &str,
        ci: &BatchCi,
    ) -> Result<ChecksVerdict> {
        let builds = match ci {
            BatchCi::Queued(builds) if !builds.is_empty() => builds,
            _ => bail!("the boss queued no build on the batch branch"),
        };
        let source = format!("refs/heads/{branch}");
        let mut pending = false;
        for (name, id) in builds {
            let build = self
                .pipelines_build(*id)
                .await
                .with_context(|| format!("reading build {id} of `{name}`"))?;
            anyhow::ensure!(
                build["id"].as_u64() == Some(id.get())
                    && build["sourceBranch"].as_str() == Some(source.as_str())
                    && build["sourceVersion"]
                        .as_str()
                        .is_some_and(|built| built.eq_ignore_ascii_case(head)),
                "Azure Pipelines didn't confirm that build {id} of `{name}` built the batch \
                 branch's head"
            );
            match (build["status"].as_str(), build["result"].as_str()) {
                (Some("completed"), Some("succeeded" | "partiallySucceeded")) => {}
                (Some("completed"), _) => return Ok(ChecksVerdict::Failed(name.clone())),
                _ => pending = true,
            }
        }
        Ok(if pending {
            ChecksVerdict::Pending
        } else {
            ChecksVerdict::Passed
        })
    }
}

/// Fails unless `branch` is one of the merge queue's batch branches: `proofkin/queue/<n>`.
fn batch_branch(branch: &str) -> Result<()> {
    let n = branch.strip_prefix(BATCH_BRANCHES).unwrap_or_default();
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        bail!("unexpected batch branch name {branch:?}");
    }
    Ok(())
}

/// The pipelines of the required build validations among branch policy `configs` (as
/// `az repos policy list` lists them), each once, by its first validation's name (see
/// [`policy_name`]): those whose builds hold a pull request into the branch. One limited to
/// some of the files a pull request changes is among them: a batch is tested with no fewer
/// builds than its pull requests were.
fn build_validations(configs: &Value) -> Result<Vec<(String, u64)>> {
    let configs = configs
        .as_array()
        .context("az repos policy list didn't answer a list")?;
    let mut found: Vec<(String, u64)> = Vec::new();
    for config in configs.iter().filter(|c| blocking(c) && is_build_policy(c)) {
        let name = policy_name(config).replace('`', "'");
        let pipeline = config["settings"]["buildDefinitionId"]
            .as_u64()
            .filter(|id| *id > 0)
            .with_context(|| format!("Azure DevOps didn't say which pipeline `{name}` runs"))?;
        if !found.iter().any(|(_, known)| *known == pipeline) {
            found.push((name, pipeline));
        }
    }
    Ok(found)
}

/// Why CI doesn't run on batch branches built on base branch `base`, which has no required
/// build validation, and what to add.
fn no_build_validation(base: &str) -> String {
    format!(
        "CI doesn't run on batch branches: {base} has no required build validation policy, \
         whose pipeline the boss would run on them"
    )
}
