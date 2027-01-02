//! Pull requests on GitHub: asking reviewers, the boss's checks of a plan's pull request
//! before it merges it, the merge, and opening pull requests.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::pulls::body::{Current, HeadChecks, Host, Update};
use crate::pulls::merge_rules::{self, HeadCheck, MergeRules};
use crate::pulls::{MayMerge, MergeWrite, PullBase, approvals};

fn pull_base(pr: &serde_json::Value) -> Result<PullBase> {
    let branch = pr["baseRefName"]
        .as_str()
        .filter(|base| safe_branch(base))
        .context("GitHub didn't report the pull request's base branch")?;
    // baseRefOid can lag the branch (and survives deletion). Only the live ref pins the diff.
    let commit = pr["baseRef"]["target"]["oid"]
        .as_str()
        .filter(|oid| full_commit_id(oid))
        .context("GitHub didn't identify the pull request's base commit")?;
    Ok(PullBase {
        branch: branch.to_owned(),
        commit: commit.to_owned(),
    })
}

/// Why [`GithubCredentials::check_unattended_pull`] finds a pull request not ready when its
/// head's rollup failed.
pub(crate) const CHECKS_FAILED: &str = "failed GitHub checks need to be fixed";

impl GithubCredentials {
    pub(crate) async fn collaborator_can_write(&self, slug: &str, login: &str) -> Result<bool> {
        Ok(self.collaborator_permission(slug, login).await?
            == crate::repo_access::RepoPermission::Write)
    }

    /// What GitHub account `login` may do in repository `slug`, as GitHub counts it: as a
    /// collaborator, through a team or through its organization's base permission. An
    /// account GitHub doesn't know, or that can't see the repository, has none.
    pub async fn collaborator_permission(
        &self,
        slug: &str,
        login: &str,
    ) -> Result<crate::repo_access::RepoPermission> {
        use crate::repo_access::RepoPermission;
        if !login_ok(login) {
            return Ok(RepoPermission::None);
        }
        let endpoint = format!("repos/{slug}/collaborators/{login}/permission");
        let out = self
            .with_gh(|mut cmd| {
                cmd.args(["api", "--hostname", &self.host, &endpoint]);
                async move {
                    tokio::time::timeout(Duration::from_secs(60), cmd.output())
                        .await
                        .context("GitHub didn't answer the collaborator permission request")?
                        .context("running the GitHub CLI (gh)")
                }
            })
            .await?;
        if !out.status.success() {
            let error = String::from_utf8_lossy(&out.stderr);
            if error.contains("(HTTP 404)") {
                return Ok(RepoPermission::None);
            }
            bail!(
                "couldn't check {login}'s repository permission: {}",
                error.trim()
            );
        }
        let answer: serde_json::Value = serde_json::from_slice(&out.stdout)
            .context("reading GitHub's collaborator permission")?;
        let permission = answer["permission"]
            .as_str()
            .context("GitHub didn't report the collaborator's permission")?;
        // GitHub reports the effective base permission, including write for maintain.
        Ok(RepoPermission::from_github(permission))
    }

    /// Asks GitHub account `login` to review pull request `number` of the repository. GitHub
    /// refuses accounts that aren't its collaborators, and the pull request's author; the
    /// error says why, in its words.
    pub async fn request_reviewer(&self, repo: &Repo, number: u64, login: &str) -> Result<()> {
        if !login_ok(login) {
            bail!("{login:?} isn't a GitHub login");
        }
        let endpoint = format!("repos/{}/pulls/{number}/requested_reviewers", repo.slug);
        let body = serde_json::json!({ "reviewers": [login] }).to_string();
        let out = self
            .with_gh(|mut cmd| {
                cmd.args(["api", "--method", "POST", "--hostname", &self.host])
                    .args([&endpoint, "--input", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let body = body.as_bytes();
                async move {
                    let mut child = cmd.spawn().context("running the GitHub CLI (gh)")?;
                    if let Some(mut stdin) = child.stdin.take() {
                        use tokio::io::AsyncWriteExt;
                        stdin
                            .write_all(body)
                            .await
                            .context("sending the request to the GitHub CLI")?;
                    }
                    child
                        .wait_with_output()
                        .await
                        .context("running the GitHub CLI (gh)")
                }
            })
            .await?;
        if out.status.success() {
            return Ok(());
        }
        // GitHub's message, from its JSON answer or the CLI's.
        let said = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_owned());
        bail!("{}", reviewer_refusal(&said, &repo.slug))
    }

    pub(crate) async fn pull_request_state(&self, slug: &str, number: u64) -> Result<Reply> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        GhApi::new(self.clone())
            .graphql(
                "query PullRequestState($owner: String!, $name: String!, $number: Int!) {
                    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                        id state mergeable mergeStateStatus isDraft baseRefName baseRefOid headRefName headRefOid isCrossRepository body
                        baseRef { target { oid } }
                        baseRefChanges: timelineItems(itemTypes: [BASE_REF_CHANGED_EVENT], last: 1) { totalCount }
                        author { login }
                        mergedBy { login }
                        commits(last: 1) { nodes { commit { oid
                            author { name user { login } } committer { user { login } }
                            statusCheckRollup { state
                                contexts(first: 100) { pageInfo { hasNextPage } nodes {
                                    ... on CheckRun {
                                        name status conclusion completedAt detailsUrl
                                        checkSuite { status app { slug } }
                                    }
                                    ... on StatusContext { context state }
                                } }
                            }
                        } } }
                    } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "number": number }),
            )
            .await
    }

    /// Lists every check of `pr`, pull request `number`'s state as [`Self::pull_request_state`]
    /// read it, in its head's rollup (#3032): when GitHub said more than its first page of
    /// checks exist, reads them all again, page by page, in their place. Fails when the head
    /// moved meanwhile.
    pub(crate) async fn read_whole_rollup(
        &self,
        slug: &str,
        number: u64,
        pr: &mut serde_json::Value,
    ) -> Result<()> {
        const CONTEXTS: &str = "/commits/nodes/0/commit/statusCheckRollup/contexts";
        let more = |contexts: &serde_json::Value| contexts["pageInfo"]["hasNextPage"].as_bool();
        if pr.pointer(CONTEXTS).and_then(more) != Some(true) {
            return Ok(());
        }
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let head = pr["headRefOid"].as_str().unwrap_or_default().to_owned();
        let mut nodes = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let data = reviews::confirmed(
                GhApi::new(self.clone())
                    .graphql(
                        "query PullRequestRollupPage($owner: String!, $name: String!, $number: Int!, $after: String) {
                            repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                                headRefOid
                                commits(last: 1) { nodes { commit { oid statusCheckRollup {
                                    contexts(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes {
                                        ... on CheckRun {
                                            name status conclusion completedAt detailsUrl
                                            checkSuite { status app { slug } }
                                        }
                                        ... on StatusContext { context state }
                                    } }
                                } } } }
                            } }
                        }",
                        serde_json::json!({
                            "owner": owner, "name": name, "number": number, "after": after
                        }),
                    )
                    .await?,
            )?;
            let page = &data["repository"]["pullRequest"];
            if page["headRefOid"].as_str() != Some(head.as_str())
                || page["commits"]["nodes"][0]["commit"]["oid"].as_str() != Some(head.as_str())
            {
                bail!("the pull request's head changed while its checks were read");
            }
            let contexts = page
                .pointer(CONTEXTS)
                .context("GitHub didn't list the head's checks")?;
            nodes.extend(
                contexts["nodes"]
                    .as_array()
                    .context("GitHub didn't list the head's checks")?
                    .iter()
                    .cloned(),
            );
            if more(contexts) != Some(true) {
                break;
            }
            let cursor = contexts["pageInfo"]["endCursor"]
                .as_str()
                .filter(|cursor| after.as_deref() != Some(*cursor))
                .context("GitHub didn't say where the head's next checks start")?;
            after = Some(cursor.to_owned());
        }
        let contexts = pr
            .pointer_mut(CONTEXTS)
            .context("the pull request's checks aren't listed")?;
        *contexts = serde_json::json!({ "pageInfo": { "hasNextPage": false }, "nodes": nodes });
        Ok(())
    }

    /// Every check of pull request `number`'s head `head` by name, however many it has (#4783).
    /// Fails when the head moved.
    pub(crate) async fn every_check(
        &self,
        slug: &str,
        number: u64,
        head: &str,
    ) -> Result<Vec<HeadCheck>> {
        let mut data = reviews::confirmed(self.pull_request_state(slug, number).await?)?;
        let pr = &mut data["repository"]["pullRequest"];
        if pr["headRefOid"].as_str() != Some(head) {
            bail!("the pull request's head changed while its checks were read");
        }
        self.read_whole_rollup(slug, number, pr).await?;
        crate::pulls::head_checks(&pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"])
            .context("GitHub didn't list the head's checks")
    }

    /// Fills in `head` in Proofkin's part of the description of pull request `number` (#4643),
    /// read just before: GitHub takes only a whole description. A write isn't tried again, as
    /// a person may have edited the description meanwhile.
    pub(crate) async fn update_description(
        &self,
        slug: &str,
        number: u64,
        head: &HeadChecks,
    ) -> Result<Update> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let api = GhApi::new(self.clone());
        let data = reviews::confirmed(
            api.graphql(
                "query PullRequestDescription($owner: String!, $name: String!, $number: Int!) {
                    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                        id state body
                    } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "number": number }),
            )
            .await?,
        )?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("OPEN") {
            return Ok(Update::Same);
        }
        let (Some(id), Some(text)) = (pr["id"].as_str(), pr["body"].as_str()) else {
            bail!("GitHub didn't give the pull request's description");
        };
        let current = Current {
            host: Host::Github,
            text: text.to_owned(),
        };
        let update = current.update(head);
        if let Update::To(body) = &update {
            let data = reviews::confirmed(
                api.graphql(
                    "mutation UpdatePullRequestDescription($id: ID!, $body: String!) { updatePullRequest(input: {pullRequestId: $id, body: $body}) { pullRequest { id } } }",
                    serde_json::json!({ "id": id, "body": body }),
                )
                .await?,
            )?;
            if !data["updatePullRequest"]["pullRequest"].is_object() {
                bail!("GitHub didn't confirm that it updated the description");
            }
        }
        Ok(update)
    }

    pub(crate) async fn comment_on_pull_request(&self, id: &str, body: &str) -> Result<()> {
        let reply = GhApi::new(self.clone())
            .graphql(
                "mutation PullRequestUpdateComment($id: ID!, $body: String!) { addComment(input: {subjectId: $id, body: $body}) { clientMutationId } }",
                serde_json::json!({ "id": id, "body": body }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        if !data["addComment"].is_object() {
            bail!("GitHub didn't confirm that it added the comment");
        }
        Ok(())
    }

    /// Whether a review of pull request `number` asks for changes (#2462): GitHub's review
    /// decision, or, where the repository requires no reviews and GitHub decides none, a
    /// latest review by someone with write access (see [`asks_for_changes`]).
    pub(crate) async fn changes_requested(&self, slug: &str, number: u64) -> Result<bool> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let data = reviews::confirmed(
            GhApi::new(self.clone())
                .graphql(
                    "query PullRequestReviewDecision($owner: String!, $name: String!, $number: Int!) {
                        repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                            reviewDecision
                            latestOpinionatedReviews(first: 100, writersOnly: true) {
                                nodes { state }
                            }
                        } }
                    }",
                    serde_json::json!({ "owner": owner, "name": name, "number": number }),
                )
                .await?,
        )?;
        Ok(asks_for_changes(&data["repository"]["pullRequest"]))
    }

    /// Closes the pull request whose node ID is `id` without merging it (#2462).
    pub(crate) async fn close_pull_request(&self, id: &str) -> Result<()> {
        let reply = GhApi::new(self.clone())
            .graphql(
                "mutation ClosePullRequest($id: ID!) { closePullRequest(input: {pullRequestId: $id}) { pullRequest { state } } }",
                serde_json::json!({ "id": id }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        if data["closePullRequest"]["pullRequest"]["state"].as_str() != Some("CLOSED") {
            bail!("GitHub didn't confirm that it closed the pull request");
        }
        Ok(())
    }

    /// Reads an adopted PR without relying on a connected worker's readiness report. `seen`
    /// is what the caller saw of it last (see [`UnattendedSeen`]): this sets how CI stands
    /// on its head once GitHub reports it open, though it then finds the PR isn't ready.
    pub(crate) async fn check_unattended_pull(
        &self,
        host: &str,
        slug: &str,
        pull: &crate::pulls::retry::PullRef,
        branch: &str,
        signed: &str,
        seen: &mut UnattendedSeen,
    ) -> Result<UnattendedPull> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        let state =
            retry_transient(Repeat::Safe, || self.pull_request_state(slug, pull.number)).await?;
        let data = reviews::confirmed(state)?;
        let pr = &data["repository"]["pullRequest"];
        check_plan_pull_branch(pr, branch)?;
        match pr["state"].as_str() {
            Some("MERGED") => return Ok(UnattendedPull::Merged),
            Some("CLOSED") => return Ok(UnattendedPull::Closed),
            Some("OPEN") => {}
            _ => bail!("GitHub didn't report the pull request's state"),
        }
        let head = pr["headRefOid"]
            .as_str()
            .filter(|head| full_commit_id(head))
            .context("GitHub didn't identify the pull request's head")?;
        let base = pull_base(pr).map_err(|error| format!("{error:#}"));
        seen.open = Some((head.to_owned(), base));
        seen.ci = Some(unattended_ci(pr));
        if pr["mergeable"].as_str() == Some("CONFLICTING") {
            bail!("merge conflicts need to be resolved");
        }
        let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
        let checks = crate::pulls::rollup_state(rollup);
        if matches!(checks.as_deref(), Some("FAILURE" | "ERROR")) {
            bail!(CHECKS_FAILED);
        }
        // An open thread needs a person or worker even when branch protection blocks the PR.
        let id = self.check_plan_review_threads(slug, pr, false).await?;
        if matches!(checks.as_deref(), Some("PENDING" | "EXPECTED")) {
            return Ok(UnattendedPull::Waiting(
                "waiting for GitHub checks to finish".into(),
            ));
        }
        if pr["mergeable"].as_str() == Some("UNKNOWN") {
            return Ok(UnattendedPull::Waiting(
                "waiting for GitHub to report mergeability".into(),
            ));
        }
        // No CI check on the head: CI may not have started yet, or never start (#1367). No
        // peer holds the branch here to start it again.
        let mut unread = String::new();
        if !crate::pulls::ci_started(pr) {
            if seen.bare.as_ref().is_none_or(|(at, _)| at != head) {
                seen.bare = Some((head.to_owned(), std::time::Instant::now()));
            }
            let waited = seen
                .bare
                .as_ref()
                .map_or(Duration::ZERO, |(_, since)| since.elapsed());
            match self.ci_not_started(slug, head, waited, CI_START_WAIT).await {
                Ok(Some(found)) => {
                    return Ok(UnattendedPull::Waiting(format!(
                        "{}; no peer holds the branch to start it again: push a commit to it",
                        found.describe()
                    )));
                }
                Ok(None) => {}
                Err(error) => {
                    unread = crate::redact::redact(&format!(" ({error:#})")).0;
                }
            }
        }
        let behind = seen.behind_ok
            && pr["mergeStateStatus"].as_str() == Some("BEHIND")
            && pr["mergeable"].as_str() == Some("MERGEABLE")
            && pr["isDraft"].as_bool() == Some(false);
        if !behind {
            check_plan_pull_clean(pr, false, false)?;
        }
        // Without branch protection GitHub reports a head clean before its CI starts.
        if !crate::pulls::ci_started(pr) {
            return Ok(UnattendedPull::Waiting(format!(
                "waiting for GitHub checks to start{unread}"
            )));
        }
        ci::require_passed_checks(&GhApi::new(self.clone()), slug, pull.number, head).await?;
        retry_transient(Repeat::Safe, || {
            self.require_pull_ancestry(slug, signed, head)
        })
        .await?;
        let base = pull_base(pr)?;
        let ready = ReadyPullRequest {
            number: pull.number,
            url: pull.url.clone(),
            head: head.to_owned(),
            base: base.branch,
            base_commit: base.commit,
            without_ci: None,
        };
        Ok(UnattendedPull::Ready { id, ready })
    }

    async fn require_pull_ancestry(&self, slug: &str, signed: &str, head: &str) -> Result<()> {
        if !full_commit_id(signed) || !full_commit_id(head) {
            bail!("the signed work or the pull request's head isn't a full commit ID");
        }
        if head == signed {
            return Ok(());
        }
        let out = self.compare(slug, signed, head).await?;
        let compared = gh_answer(
            out.status.success(),
            &out.stdout,
            &out.stderr,
            "GitHub couldn't compare the signed work to the pull request's head",
        )?;
        if compared["merge_base_commit"]["sha"].as_str() != Some(signed) {
            bail!("the branch no longer contains the signed work");
        }
        Ok(())
    }

    /// What gh says to GitHub's comparison of `head` to `base`.
    async fn compare(&self, slug: &str, base: &str, head: &str) -> Result<std::process::Output> {
        let endpoint = format!("repos/{slug}/compare/{base}...{head}?per_page=1");
        self.with_gh(|mut cmd| {
            cmd.args(["api", "--hostname", &self.host, &endpoint]);
            async move {
                tokio::time::timeout(Duration::from_secs(60), cmd.output())
                    .await
                    .context("GitHub didn't answer the commit comparison")?
                    .context("running the GitHub CLI (gh)")
            }
        })
        .await
    }

    /// Whether `head` doesn't contain the current commit of the base branch `base`.
    pub(crate) async fn base_missing(&self, slug: &str, base: &str, head: &str) -> Result<bool> {
        if base.starts_with('-') || base.contains("..") || base.contains(['?', '#', ' ']) {
            bail!("GitHub reported an unexpected base branch name");
        }
        let out = self.compare(slug, base, head).await?;
        let compared = gh_answer(
            out.status.success(),
            &out.stdout,
            &out.stderr,
            "GitHub couldn't compare the pull request's head to its base branch",
        )?;
        let behind = compared["behind_by"]
            .as_u64()
            .context("GitHub's commit comparison didn't say how far behind the head is")?;
        Ok(behind > 0)
    }

    pub(crate) async fn check_review_pull(
        &self,
        slug: &str,
        number: u64,
        branch: &str,
    ) -> Result<ReviewPull> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let data = reviews::confirmed(GhApi::new(self.clone()).graphql(
            "query PullRequestDeclineRevision($owner: String!, $name: String!, $number: Int!) {
                repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                    id state title baseRefOid headRefName headRefOid isCrossRepository
                    commits(last: 1) { nodes { commit {
                        oid status { context(name: \"proofkin\") { state description } }
                    } } }
                } }
            }",
            serde_json::json!({ "owner": owner, "name": name, "number": number }),
        ).await?)?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("OPEN") {
            bail!("GitHub didn't report the pull request as open");
        }
        check_plan_pull_branch(pr, branch)?;
        let oid = |field: &str| {
            pr[field]
                .as_str()
                .filter(|oid| full_commit_id(oid))
                .map(str::to_owned)
                .with_context(|| format!("GitHub didn't report the pull request's {field}"))
        };
        let head = oid("headRefOid")?;
        let commit = &pr["commits"]["nodes"][0]["commit"];
        let status = &commit["status"]["context"];
        let decline_status = commit["oid"].as_str() == Some(head.as_str())
            && status["state"].as_str() == Some("FAILURE")
            && status["description"]
                .as_str()
                .is_some_and(|description| description.starts_with(reviews::DECLINED_STATUS));
        Ok(ReviewPull {
            id: pr["id"]
                .as_str()
                .context("GitHub didn't identify the pull request")?
                .to_owned(),
            title: pr["title"]
                .as_str()
                .context("GitHub didn't report the pull request's title")?
                .to_owned(),
            head,
            base: oid("baseRefOid")?,
            decline_status,
        })
    }

    pub(crate) async fn pull_request_diff(&self, slug: &str, number: u64) -> Result<String> {
        self.diff_of(&format!("repos/{slug}/pulls/{number}")).await
    }

    /// What changed in `slug` from commit `since` to `head`, as a diff.
    pub(crate) async fn compare_diff(&self, slug: &str, since: &str, head: &str) -> Result<String> {
        self.diff_of(&format!("repos/{slug}/compare/{since}...{head}"))
            .await
    }

    async fn diff_of(&self, endpoint: &str) -> Result<String> {
        let args = [
            "api",
            "--hostname",
            &self.host,
            "--header",
            "Accept: application/vnd.github.diff",
            endpoint,
        ];
        let out = RAW_API
            .read(&args, |args| async move {
                self.with_gh(|mut cmd| {
                    cmd.args(&args);
                    async move {
                        tokio::time::timeout(Duration::from_secs(60), cmd.output())
                            .await
                            .context("GitHub didn't answer the pull request diff request")?
                            .context("running the GitHub CLI (gh)")
                    }
                })
                .await
            })
            .await?;
        if !out.status.success() {
            bail!(
                "GitHub couldn't provide the pull request diff: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Checks the pull request the folder's agent reported `ready` before the boss merges it,
    /// and returns its ID. It passes only once CI ran on the ready head and passed. Older
    /// agents report a head ready as soon as GitHub calls it clean, even before its CI
    /// starts, so this asks GitHub again every `wait.every`, for up to `wait.up_to`, while
    /// the checks haven't started or finished. When `strict` (the merge queue), a head that
    /// doesn't contain its base branch's current commit is reported behind: its CI didn't
    /// test what merging it would make. When `ready` carries the signed record of the checks
    /// its agent ran on the head without CI (which the caller verified), the head passes
    /// without CI too, as long as no CI started on it and the repository has no CI workflow
    /// (#1153). With `stuck`, the limits of the folder's checks, a check run GitHub still
    /// reports unfinished past its limit while its workflow run says the job is done is stuck
    /// (#1623): the boss re-runs that job once and answers [`PlanMergeCheck::Reran`], and
    /// fails once it is stuck again. It waits for such a check while it runs within its
    /// limit, even past `wait.up_to`. The check runs of the workflows started by those labels
    /// of its pull request step (`labeled`) that the pull request has count as required ones
    /// (#1646): until one from each is on the head, it waits up to [`LABELED_CHECKS_WAIT`] (at
    /// most `wait.up_to`) and then answers [`PlanMergeCheck::LabeledMissing`], unless it
    /// waited for them on this head already. A run of such a workflow, or of one that calls it,
    /// that hasn't finished though its check runs did keeps it waiting for up to
    /// [`LABELED_CHECKS_WAIT`] after the last one finished, even past `wait.up_to`: GitHub adds
    /// the check run of a job that needs them only as it starts (#2059). A cancelled check run
    /// that another run of its job on the head replaced counts for nothing, so a head GitHub
    /// calls `UNSTABLE` only for it is clean; one that none replaced fails the check, as a
    /// failed one does (#1717). Once its checks passed, it waits for what the base branch's
    /// rules still need (#2496), reading the rules again when the repository's rulesets,
    /// branch protection or merge queue change, as its GitHub events say, after the
    /// repository's event subscription connects or drops, and once the rules' look interval
    /// passed (see [`merge_rules::RulesWait`], #2522).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn check_plan_merge(
        &self,
        host: &str,
        slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
        stuck: Option<&ci::CheckLimits>,
        labeled: &LabeledChecks,
    ) -> Result<PlanMergeCheck> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        // Never use a peer's URL as a command target: check it against the step's folder.
        let url = format!("https://{host}/{slug}/pull/{}", ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !full_commit_id(&ready.head) {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        let api = GhApi::new(self.clone());
        let short = &ready.head[..7];
        // The workflows started by those of its step's labels that the pull request has.
        let workflows = if labeled.labels.is_empty() {
            Vec::new()
        } else {
            let labels = self.labels_on(slug, ready.number, &labeled.labels).await?;
            self.labeled_workflows(slug, &labels).await?
        };
        let started = tokio::time::Instant::now();
        let deadline = started + wait.up_to;
        let labeled_wait = LABELED_CHECKS_WAIT.min(wait.up_to);
        let mut extended = false;
        // The jobs of the repository's workflows that call another, read once (#1717).
        let mut calls = None;
        // The base branch's rules, read once its checks passed (#2496), and the wait that
        // says when to read them again: on a change to the repository's rules, as its GitHub
        // events tell (#2522), after a reconnect, or once their look interval passed.
        let mut rules: Option<MergeRules> = None;
        let mut rules_wait: Option<merge_rules::RulesWait> = None;
        let mut reread = false;
        loop {
            let mut unmet = Vec::new();
            // A read that fails for a moment, or whose answer couldn't be read, is made again
            // (#3351).
            let state =
                retry_transient(Repeat::Safe, || self.pull_request_state(slug, ready.number))
                    .await?;
            let data = reviews::confirmed(state)?;
            let pr = &data["repository"]["pullRequest"];
            if pr["state"].as_str() != Some("OPEN") {
                bail!("GitHub didn't report the pull request as open");
            }
            if pr["headRefOid"].as_str() != Some(ready.head.as_str()) {
                bail!("the pull request's head changed on GitHub");
            }
            check_plan_pull_branch(pr, branch)?;
            let target = pull_base(pr)?;
            target.require(ready)?;
            // Waiting for CI won't resolve a conflict or mark a draft ready for review.
            if pr["mergeable"].as_str() == Some("CONFLICTING")
                || pr["isDraft"].as_bool() != Some(false)
            {
                bail!("GitHub didn't report the pull request as clean and mergeable");
            }
            let mut head = ci::ready_head(&api, host, slug, ready.number, &ready.head).await?;
            let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
            // Which job each check run runs, once one was cancelled (#1717).
            let listed = rollup["contexts"]["nodes"].as_array();
            let jobs = if head
                .check_runs
                .iter()
                .chain(listed.into_iter().flatten())
                .any(jobs::cancelled_run)
            {
                let jobs = self
                    .head_jobs(host, slug, &ready.head, &head.check_runs, &mut calls)
                    .await?;
                head.verdict = head.verdict_with(&jobs);
                Some(jobs)
            } else {
                None
            };
            let ci::ReadyHead {
                mut verdict,
                mut running,
                check_runs,
                ..
            } = head;
            // The check runs of the workflows its step's labels start count too (#1646).
            let mut missing = Vec::new();
            // A job of theirs may yet start, once the jobs it needs finished (#2059).
            let mut settling = false;
            if !workflows.is_empty() {
                let runs = self
                    .labeled_runs(host, slug, &ready.head, &workflows)
                    .await?;
                let found = runs.state(&check_runs);
                settling = found.settling;
                verdict = found.verdict(verdict);
                for job in found.running {
                    if !running.contains(&job) {
                        running.push(job);
                    }
                }
                if !labeled.waited {
                    missing = found.missing;
                }
            }
            if let ChecksVerdict::Failed(name) = &verdict {
                bail!("not all GitHub checks passed: `{name}` failed on `{short}`");
            }
            if let ChecksVerdict::Cancelled(name) = &verdict {
                bail!(
                    "`{name}` was cancelled on `{short}` {}",
                    crate::pulls::NO_OTHER_RUN
                );
            }
            // The pull request's state may predate checks that finished since it was read.
            let pending = verdict == ChecksVerdict::Pending
                || matches!(
                    crate::pulls::rollup_state(rollup).as_deref(),
                    Some("PENDING" | "EXPECTED")
                );
            // GitHub may still be working out whether the pull request can be merged.
            let unknown = pr["mergeable"].as_str() == Some("UNKNOWN")
                || pr["mergeStateStatus"].as_str() == Some("UNKNOWN");
            let settled = !pending && !unknown;
            let without_ci = settled
                && verdict == ChecksVerdict::NotStarted
                && ready.without_ci.is_some()
                && self.workflow_files(slug).await?.is_empty();
            let passed = settled && (verdict == ChecksVerdict::Passed || without_ci);
            // Its checks passed, but a workflow its step's labels start ran none on the head:
            // after a while, the boss goes on without it.
            let labeled_out = passed && !missing.is_empty();
            if labeled_out && started.elapsed() >= labeled_wait {
                let words = labeled::missing_words(&missing, short, labeled_wait);
                return Ok(PlanMergeCheck::LabeledMissing(words));
            }
            if passed && missing.is_empty() {
                // The boss merges only once the base branch's rules are met, though its
                // account could bypass them (#2496): it waits for what they still need.
                let read = match rules.take().filter(|_| !reread) {
                    Some(read) => read,
                    None => {
                        let base = &target.branch;
                        // Subscribed before the read, so a change during it isn't missed.
                        rules_wait
                            .get_or_insert_with(|| {
                                merge_rules::RulesWait::new(
                                    crate::github_events::hub(),
                                    &format!("{host}/{slug}"),
                                    base,
                                )
                            })
                            .reading();
                        reread = false;
                        merge_rules::read(&api, slug, base).await
                    }
                };
                unmet = self.rules_unmet(slug, ready.number, pr, &read).await?;
                rules = Some(read);
            }
            if passed && missing.is_empty() && unmet.is_empty() {
                // GitHub says UNSTABLE for a cancelled check run, though another run of its
                // job replaced it (#1717).
                let replaced = jobs
                    .as_ref()
                    .is_some_and(|jobs| crate::pulls::passed_with_replaced(rollup, jobs));
                // A merge queue blocks a direct merge: the boss adds it to the queue.
                let queue = rules.as_ref().is_some_and(|read| read.rules.merge_queue);
                check_plan_pull_clean(pr, replaced, queue)?;
                let id = self.check_plan_review_threads(slug, pr, true).await?;
                if strict {
                    let missing = retry_transient(Repeat::Safe, || {
                        self.base_missing(slug, &target.branch, &ready.head)
                    })
                    .await?;
                    if missing {
                        return Ok(PlanMergeCheck::Behind {
                            base: target.branch,
                        });
                    }
                }
                if without_ci {
                    return Ok(PlanMergeCheck::WithoutCi(id, target));
                }
                return Ok(PlanMergeCheck::Ready(id, target));
            }
            // A check run still unfinished past its limit, while its workflow run says its job
            // is done, is stuck (#1623): its job is re-run once, then it is left to a person.
            // One that runs within its limit is waited for, as is a labeled workflow's job that
            // may yet start.
            let mut within = settling;
            if let Some(limits) = stuck.filter(|_| verdict == ChecksVerdict::Pending) {
                let now = chrono::Utc::now();
                for job in &running {
                    if !job.past(limits, now) {
                        within = true;
                        continue;
                    }
                    match ci::stuck_job(&api, slug, job).await? {
                        ci::StuckJob::Running => {}
                        ci::StuckJob::Stuck => {
                            ci::rerun_job(&api, slug, job).await?;
                            return Ok(PlanMergeCheck::Reran(job.name()));
                        }
                        ci::StuckJob::StuckAgain => {
                            bail!("CI's `{}` check is stuck in progress", job.name())
                        }
                    }
                }
            }
            let now = tokio::time::Instant::now();
            extended |= within && now >= deadline;
            if now >= deadline && !within {
                if labeled_out {
                    let words = labeled::missing_words(&missing, short, labeled_wait);
                    return Ok(PlanMergeCheck::LabeledMissing(words));
                }
                let waited = if extended {
                    now.duration_since(started)
                } else {
                    wait.up_to
                };
                let waited = crate::pulls::duration_words(waited);
                if !unmet.is_empty() {
                    bail!(
                        "the base branch's rules weren't met in {waited}, and the boss never \
                         bypasses them: {}",
                        unmet.join("; ")
                    );
                }
                if verdict == ChecksVerdict::NotStarted {
                    bail!("no GitHub checks started on `{short}` in {waited}");
                }
                if pending {
                    bail!("GitHub checks on `{short}` didn't finish in {waited}");
                }
                bail!("GitHub didn't report the pull request as clean and mergeable in {waited}");
            }
            // Less often while the token's rate limit runs low (#1212).
            let every = rate_limit::pace(&self.host, &self.user, wait.every);
            let left = deadline.saturating_duration_since(now);
            let pause = if left.is_zero() {
                every
            } else {
                every.min(left)
            };
            match rules_wait.as_mut() {
                // A change to the rules wakes it to read them again (#2522).
                Some(rules_wait) => reread |= rules_wait.wait(pause).await,
                None => tokio::time::sleep(pause).await,
            }
        }
    }

    async fn check_plan_review_threads(
        &self,
        slug: &str,
        pr: &serde_json::Value,
        writer_only: bool,
    ) -> Result<String> {
        let id = pr["id"]
            .as_str()
            .context("GitHub didn't identify the pull request")?;
        if reviews::has_open_thread(self, slug, id, writer_only).await? {
            if writer_only {
                return Err(OpenReviewThread.into());
            }
            bail!("an open review thread needs to be resolved");
        }
        Ok(id.to_owned())
    }

    /// Whether the pull request `ready` names is open, merged (by this account at the ready
    /// head, a merge whose answer was lost, #1132, or otherwise) or closed without a merge
    /// (#2805).
    pub(crate) async fn plan_pull_state(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<PullState> {
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
        let pr = &data["repository"]["pullRequest"];
        match pr["state"].as_str() {
            Some("OPEN") => Ok(PullState::Open),
            Some("CLOSED") => Ok(PullState::Closed),
            Some("MERGED") => {
                let by_boss = pr["headRefOid"].as_str() == Some(ready.head.as_str())
                    && pr["mergedBy"]["login"]
                        .as_str()
                        .is_some_and(|login| login.eq_ignore_ascii_case(&self.user));
                Ok(PullState::Merged { by_boss })
            }
            _ => bail!("GitHub didn't report whether the pull request is open"),
        }
    }

    /// The paths pull request `ready` changes at its ready head, as GitHub lists its files,
    /// a renamed file's old path too (#1814): read while GitHub reports that head before and
    /// after, and only when GitHub lists them all (it lists 3,000 at most).
    pub(crate) async fn plan_pull_paths(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<String>> {
        let files = self.plan_pull_files(host, slug, ready).await?;
        Ok(files
            .into_iter()
            .flat_map(|file| std::iter::once(file.filename).chain(file.previous_filename))
            .collect())
    }

    /// The files pull request `ready` changes at its ready head, as [`Self::plan_pull_paths`]
    /// reads them, with how each changed, its blob ID and its patch where GitHub gives them
    /// (#3040).
    pub(crate) async fn plan_pull_files(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<crate::pulls::ChangedFile>> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        let retargets = self.plan_pull_at_head(slug, ready).await?.1;
        let api = GhApi::new(self.clone());
        let mut changed = Vec::new();
        for page in 1..=30 {
            let endpoint = format!(
                "repos/{slug}/pulls/{}/files?per_page=100&page={page}",
                ready.number
            );
            let listed = api.rest("GET", &endpoint, None).await?;
            let files = listed
                .as_array()
                .context("GitHub didn't list the files the pull request changes")?;
            for file in files {
                let path = file["filename"]
                    .as_str()
                    .context("GitHub didn't name a file the pull request changes")?;
                let text = |key: &str| file[key].as_str().map(str::to_owned);
                changed.push(crate::pulls::ChangedFile {
                    filename: path.to_owned(),
                    previous_filename: text("previous_filename"),
                    status: text("status"),
                    patch: text("patch").filter(|patch| !patch.trim().is_empty()),
                });
            }
            if files.len() < 100 {
                let (base, after) = self.plan_pull_at_head(slug, ready).await?;
                if after != retargets {
                    // Retargeted and back while the pages were read: they may list another
                    // target's files, though both ends of the diff look the same again.
                    return Err(crate::pulls::BaseChanged(base).into());
                }
                return Ok(changed);
            }
        }
        bail!("GitHub lists only the first 3,000 files a pull request changes")
    }

    /// Pin both ends of the diff before and after reading the pages of files, with how many
    /// times the pull request's base was changed: a retarget and back leaves both ends as they
    /// were, but not that count.
    async fn plan_pull_at_head(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<(PullBase, u64)> {
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("OPEN") {
            bail!("GitHub didn't report the pull request as open");
        }
        if pr["headRefOid"].as_str() != Some(ready.head.as_str()) {
            bail!("the pull request's head changed on GitHub");
        }
        let base = pull_base(pr)?;
        base.require(ready)?;
        let retargets = pr["baseRefChanges"]["totalCount"]
            .as_u64()
            .context("GitHub didn't count the changes of the pull request's base branch")?;
        Ok((base, retargets))
    }

    /// Merges the base branch into the branch of the pull request `ready` names through
    /// GitHub's update-branch API, as the boss, with a merge commit as the step's agent would
    /// make, and only while its head is still the ready head (#1164). Any refusal other than
    /// a conflict or a moved head fails with GitHub's message.
    pub(crate) async fn update_plan_pull_branch(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        let url = format!("https://{host}/{slug}/pull/{}", ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !full_commit_id(&ready.head) {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        update_pull_branch(&GhApi::new(self.clone()), slug, ready.number, &ready.head).await
    }

    /// Asks GitHub to merge the pull request at its ready head, as the boss, only as the base
    /// branch's rules allow (#2496). It never bypasses them: no `--admin`, and no merge while
    /// they still need something, though its account could bypass them. When they require
    /// GitHub's merge queue, it adds the pull request to the queue ([`MergeStart::Queued`]);
    /// otherwise it merges with the method the repository's merge settings and the rules allow,
    /// the repository's default first, and never a merge commit when they require a linear
    /// history. A squash keeps its commits' trailers. A refusal, or no answer, is a
    /// [`MergeRefusal`]. It asks `still_may`, then `may`, after all it reads first, right before
    /// either write: [`MergeStart::Kept`] when the first says no (#4620), and the second's error
    /// when it refuses. One already in the queue stays there.
    pub(crate) async fn merge_plan_pull(
        &self,
        slug: &str,
        id: &str,
        ready: &ReadyPullRequest,
        still_may: StillMay<'_>,
        may: &MayMerge<'_>,
    ) -> Result<MergeStart> {
        let api = GhApi::new(self.clone());
        let rules = merge_rules::read(&api, slug, &ready.base).await;
        let needs = &rules.rules;
        if needs.policy.required > 0
            || needs.policy.code_owners
            || needs.policy.last_push
            || needs.conversations
            || !needs.checks.is_empty()
        {
            let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
            let pr = &data["repository"]["pullRequest"];
            if pr["headRefOid"].as_str() != Some(ready.head.as_str()) {
                bail!("the pull request's head changed on GitHub");
            }
            pull_base(pr)?.require(ready)?;
            let unmet = self.rules_unmet(slug, ready.number, pr, &rules).await?;
            if !unmet.is_empty() {
                bail!(
                    "the base branch's rules aren't met, and the boss never bypasses them: {}",
                    unmet.join("; ")
                );
            }
        }
        let queued = needs.merge_queue
            && matches!(
                self.merge_queue_state(slug, ready).await?,
                QueueState::Queued
            );
        // Check the target after the rules and queue reads, just before merging or enqueuing.
        let pull = self.plan_pull_merge_info(slug, ready.number).await?;
        pull.base.require(ready)?;
        if queued {
            return Ok(MergeStart::Queued);
        }
        if needs.merge_queue {
            return self.enqueue_plan_pull(id, ready, still_may, may).await;
        }
        let Some(method) = rules.method() else {
            bail!(
                "the repository's merge settings and the {} branch's rules allow no merge method",
                rules.branch
            );
        };
        let squash = (method == merge_rules::MergeMethod::Squash)
            .then(|| merge_rules::squash_message(&pull.title, ready.number, &pull.messages));
        let (number, on) = (ready.number.to_string(), format!("{}/{slug}", self.host));
        let body = squash.as_ref().map_or("", |(_, body)| body.as_str());
        let mut kept = false;
        let out = self
            .with_gh(|mut cmd| {
                kept = !still_may();
                let stop = kept;
                cmd.args(["pr", "merge", &number, "--repo", &on, method.flag()]);
                if let Some((subject, _)) = &squash {
                    // A multiline body can't be passed as an argument to a Windows batch launcher.
                    cmd.args(["--subject", subject, "--body-file", "-"])
                        .stdin(Stdio::piped());
                }
                cmd.args(["--match-head-commit", &ready.head]);
                cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
                let run = async move {
                    let mut child = cmd
                        .spawn()
                        .context("running the GitHub CLI (gh) to merge the pull request")?;
                    let stdin = child.stdin.take();
                    let send = async move {
                        use tokio::io::AsyncWriteExt;
                        if let Some(mut pipe) = stdin {
                            pipe.write_all(body.as_bytes()).await?;
                        }
                        std::io::Result::Ok(())
                    };
                    let (_, out) = tokio::join!(send, child.wait_with_output());
                    out.context("running the GitHub CLI (gh) to merge the pull request")
                };
                // Asked for each token it tries.
                let allowed = may(MergeWrite::Merge);
                async move {
                    if stop {
                        bail!("its owner merges it");
                    }
                    allowed?;
                    match tokio::time::timeout(Duration::from_secs(60), run).await {
                        Ok(out) => out,
                        Err(_) => Err(MergeRefusal::new(MERGE_NO_ANSWER).into()),
                    }
                }
            })
            .await;
        if kept {
            return Ok(MergeStart::Kept);
        }
        let out = out?;
        if !out.status.success() {
            return Err(MergeRefusal::new(String::from_utf8_lossy(&out.stderr).trim()).into());
        }
        // A successful CLI exit can also mean the PR was already merged or was queued.
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)
            .context("GitHub didn't confirm the merge")?;
        let pr = &data["repository"]["pullRequest"];
        if pr["id"].as_str() != Some(id)
            || pr["state"].as_str() != Some("MERGED")
            || !pr["mergedBy"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(&self.user))
        {
            bail!("GitHub didn't confirm that the boss merged the pull request");
        }
        Ok(MergeStart::Merged)
    }

    /// The base branch, title and commit messages of pull request `number`, for its merge.
    async fn plan_pull_merge_info(&self, slug: &str, number: u64) -> Result<PlanPullInfo> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let reply = GhApi::new(self.clone())
            .graphql(
                "query PlanPullMerge($owner: String!, $name: String!, $number: Int!) {
                    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                        title baseRefName baseRef { target { oid } }
                        commits(first: 100) { nodes { commit { message } } }
                    } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "number": number }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        let pr = &data["repository"]["pullRequest"];
        let base = pull_base(pr)?;
        let messages = pr["commits"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|node| node["commit"]["message"].as_str().map(str::to_owned))
            .collect();
        Ok(PlanPullInfo {
            base,
            title: pr["title"].as_str().unwrap_or_default().to_owned(),
            messages,
        })
    }

    /// What the base branch's `rules` still need of pull request `number` (`pr`, as
    /// [`Self::pull_request_state`] read it) before the boss may merge it (#2496): the
    /// approvals they require, its conversations resolved, and their required checks passed on
    /// its head. Empty once they're met. Rulesets are readable with read access; classic branch
    /// protection only to admins, who are the only ones it lets bypass it.
    async fn rules_unmet(
        &self,
        slug: &str,
        number: u64,
        pr: &serde_json::Value,
        rules: &MergeRules,
    ) -> Result<Vec<String>> {
        let api = GhApi::new(self.clone());
        let needs = &rules.rules;
        let head = pr["headRefOid"]
            .as_str()
            .context("GitHub didn't report the pull request's head")?;
        let mut unmet = Vec::new();
        if needs.policy.required > 0 || needs.policy.code_owners || needs.policy.last_push {
            let policy =
                approvals::policy_of(&api, slug, number, &rules.branch, needs.clone()).await?;
            let reviews = approvals::read_reviews(&api, slug, number).await?;
            let pusher = reviews.head_committer.clone();
            let found =
                approvals::work_out(&policy, &reviews, head, pusher.as_deref(), &BTreeMap::new());
            unmet.extend(found.missing());
        }
        if needs.conversations {
            let id = pr["id"]
                .as_str()
                .context("GitHub didn't identify the pull request")?;
            if reviews::has_open_thread(self, slug, id, false).await? {
                unmet.push("its conversations resolved".to_owned());
            }
        }
        let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
        let checks = crate::pulls::head_checks(rollup);
        unmet.extend(
            rules
                .checks_unmet(checks.as_deref())
                .into_iter()
                .map(|rule| rule.text),
        );
        Ok(unmet)
    }

    /// Adds pull request `id` to its base branch's merge queue at its ready head (#2496).
    /// GitHub's refusal is a [`MergeRefusal`]. It asks `still_may`, then `may`, once it has each
    /// token it tries, right before the request (see [`Self::merge_plan_pull`]).
    async fn enqueue_plan_pull(
        &self,
        id: &str,
        ready: &ReadyPullRequest,
        still_may: StillMay<'_>,
        may: &MayMerge<'_>,
    ) -> Result<MergeStart> {
        let kept = AtomicBool::new(false);
        let allowed = || {
            if !still_may() {
                kept.store(true, Ordering::Relaxed);
                bail!("its owner merges it");
            }
            may(MergeWrite::Queue)
        };
        let reply = GhApi::new(self.clone())
            .graphql_if(
                "mutation EnqueuePullRequest($id: ID!, $head: GitObjectID!) {
                    enqueuePullRequest(input: {pullRequestId: $id, expectedHeadOid: $head}) {
                        mergeQueueEntry { position }
                    }
                }",
                &serde_json::json!({ "id": id, "head": ready.head }),
                &allowed,
            )
            .await;
        if kept.into_inner() {
            return Ok(MergeStart::Kept);
        }
        let reply = reply?;
        if let Some(error) = reply.errors.first() {
            return Err(MergeRefusal::new(error.message.clone()).into());
        }
        if !reply.data["enqueuePullRequest"]["mergeQueueEntry"].is_object() {
            bail!("GitHub didn't confirm that it added the pull request to its merge queue");
        }
        Ok(MergeStart::Queued)
    }

    /// Takes pull request `ready` (ID `id`) out of its base branch's merge queue, as a setting
    /// now keeps its merge with its owner (#4620). An error leaves it in the queue: one GitHub
    /// refused because the pull request isn't in it any more is none.
    pub(crate) async fn dequeue_plan_pull(
        &self,
        slug: &str,
        id: &str,
        ready: &ReadyPullRequest,
    ) -> Result<()> {
        let reply = GhApi::new(self.clone())
            .graphql(
                "mutation DequeuePullRequest($id: ID!) {
                    dequeuePullRequest(input: {id: $id}) { mergeQueueEntry { position } }
                }",
                serde_json::json!({ "id": id }),
            )
            .await;
        let refused = match reply {
            Ok(reply) => match reply.errors.first() {
                Some(error) => {
                    anyhow::anyhow!("{}", crate::github_policy::in_words(&error.message))
                }
                None => return Ok(()),
            },
            Err(error) => error,
        };
        match self.merge_queue_state(slug, ready).await {
            Ok(QueueState::Merged { .. } | QueueState::Removed(_)) => Ok(()),
            Ok(QueueState::Queued) | Err(_) => Err(refused),
        }
    }

    /// Takes pull request `ready`, which the boss added to its base branch's merge queue at that
    /// head on an earlier look, out of it (#4620). One that isn't in the queue at that head any
    /// more is left as it is: someone else may have added it again.
    pub(crate) async fn leave_merge_queue(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<()> {
        if self.merge_queue_state(slug, ready).await? != QueueState::Queued {
            return Ok(());
        }
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
        let id = data["repository"]["pullRequest"]["id"]
            .as_str()
            .context("GitHub didn't identify the pull request")?;
        self.dequeue_plan_pull(slug, id, ready).await
    }

    /// Where pull request `ready`, which the boss added to its base branch's merge queue, is
    /// now (#2496).
    pub(crate) async fn merge_queue_state(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<QueueState> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let reply = GhApi::new(self.clone())
            .graphql(
                "query PlanPullQueue($owner: String!, $name: String!, $number: Int!) {
                    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                        state headRefOid isInMergeQueue
                        timelineItems(last: 1, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT]) {
                            nodes { ... on RemovedFromMergeQueueEvent { reason } }
                        }
                    } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "number": ready.number }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        let pr = &data["repository"]["pullRequest"];
        let at_head = pr["headRefOid"].as_str() == Some(ready.head.as_str());
        Ok(match pr["state"].as_str() {
            // The queue merges the head the boss added, as the boss.
            Some("MERGED") => QueueState::Merged { by_boss: at_head },
            Some("CLOSED") => QueueState::Removed("the pull request was closed".to_owned()),
            Some("OPEN") if pr["isInMergeQueue"].as_bool() == Some(true) && at_head => {
                QueueState::Queued
            }
            Some("OPEN") if !at_head => {
                QueueState::Removed("the pull request's head changed".to_owned())
            }
            Some("OPEN") => QueueState::Removed(
                pr["timelineItems"]["nodes"][0]["reason"]
                    .as_str()
                    .filter(|reason| !reason.trim().is_empty())
                    .map_or_else(|| "GitHub didn't say why".to_owned(), crate::runs::one_line),
            ),
            _ => bail!("GitHub didn't report the pull request's state"),
        })
    }

    /// The base branch of pull request `number` (#1174).
    pub(crate) async fn plan_pull_base(&self, slug: &str, number: u64) -> Result<PullBase> {
        let data = reviews::confirmed(self.pull_request_state(slug, number).await?)?;
        pull_base(&data["repository"]["pullRequest"])
    }

    /// Opens a pull request from `head` into the repository's branch; returns its URL.
    pub async fn create_pr(
        &self,
        repo: &Repo,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        self.create_pr_with_draft(repo, head, title, body, false)
            .await
    }

    pub(crate) async fn create_pr_with_draft(
        &self,
        repo: &Repo,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String> {
        let on = format!("{}/{}", repo.host, repo.slug);
        let sent = std::sync::Mutex::new(Ok(()));
        let out = self
            .with_gh(|mut cmd| {
                cmd.args(["pr", "create", "--repo", &on, "--base", &repo.branch])
                    .args(["--head", head, "--title", title, "--body-file", "-"])
                    // A multiline body can't be passed as an argument to a Windows batch launcher.
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if draft {
                    cmd.arg("--draft");
                }
                let sent = &sent;
                async move {
                    let mut child = cmd
                        .spawn()
                        .context("running the GitHub CLI (gh) to open the pull request")?;
                    let stdin = child
                        .stdin
                        .take()
                        .context("opening a pipe to the GitHub CLI")?;
                    let send = async move {
                        use tokio::io::AsyncWriteExt;
                        let mut pipe = stdin;
                        pipe.write_all(body.as_bytes()).await
                    };
                    let (now_sent, out) = tokio::join!(send, child.wait_with_output());
                    *sent.lock().unwrap() = now_sent;
                    out.context("running the GitHub CLI (gh) to open the pull request")
                }
            })
            .await?;
        let sent = sent.into_inner().unwrap();
        if !out.status.success() {
            bail!(
                "opening the pull request failed: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        sent.context("sending the pull request's description to the GitHub CLI")?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .rev()
            .find(|l| l.starts_with("https://"))
            .unwrap_or(text.trim())
            .to_owned())
    }
}

pub(crate) struct ReviewPull {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) head: String,
    pub(crate) base: String,
    pub(crate) decline_status: bool,
}

impl ReviewPull {
    pub(crate) fn same_revision(&self, other: &Self) -> bool {
        self.id == other.id
            && self.head == other.head
            && self.base == other.base
            && self.title == other.title
    }
}

pub(crate) enum UnattendedPull {
    Ready { id: String, ready: ReadyPullRequest },
    Waiting(String),
    Merged,
    Closed,
}

/// What the boss saw last of a pull request it follows itself (see
/// [`GithubCredentials::check_unattended_pull`]).
#[derive(Debug, Default)]
pub(crate) struct UnattendedSeen {
    /// The head it saw without CI checks, and since when: CI that never started on a head
    /// without checks is told apart from CI that hasn't started yet (#1367).
    pub(crate) bare: Option<(String, std::time::Instant)>,
    /// How CI stands on its head, which its step's card shows (#1399).
    pub(crate) ci: Option<crate::protocol::Ci>,
    /// Its head and base, or why its base couldn't be read, while it is open, whether or not it
    /// is ready to merge (#5014).
    pub(crate) open: Option<(String, Result<crate::pulls::PullBase, String>)>,
    /// Set by the caller under the strict merge queue: a head GitHub reports `BEHIND` its base
    /// branch, as when branch protection requires branches to be up to date, is otherwise
    /// ready, and the queue brings it up to date in its turn (#3115).
    pub(crate) behind_ok: bool,
}

/// How CI stands on the head of pull request `pr` (as
/// [`GithubCredentials::pull_request_state`] reads it): failing once GitHub's rollup of its
/// checks failed, else not started until a check other than Proofkin's own status appears,
/// pending while one hasn't finished, else passing.
fn unattended_ci(pr: &serde_json::Value) -> crate::protocol::Ci {
    use crate::protocol::Ci;
    let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    match crate::pulls::rollup_state(rollup).as_deref() {
        Some("FAILURE" | "ERROR") => Ci::Failing,
        _ if !crate::pulls::ci_started(pr) => Ci::NotStarted,
        Some("PENDING" | "EXPECTED") => Ci::Pending,
        _ => Ci::Passing,
    }
}

/// What the boss's check of a ready pull request found.
pub(crate) enum PlanMergeCheck {
    /// Its CI passed: the pull request's ID, to merge it.
    Ready(String, PullBase),
    /// Its repository has no CI, and the checks its folder's agent ran and signed passed
    /// (#1153): the pull request's ID, to merge it.
    WithoutCi(String, PullBase),
    /// Its CI passed, but the head doesn't contain the base branch's current commit.
    Behind { base: String },
    /// A check of its head was stuck in progress (#1623): the boss re-ran its job once, and
    /// checks the head again. The check's name, as plain text.
    Reran(String),
    /// Its CI passed, but no check run from a workflow its step's labels start appeared on the
    /// head in [`LABELED_CHECKS_WAIT`] (#1646): what its card says of it. The boss checks the
    /// head again without waiting for them.
    LabeledMissing(String),
}

/// What GitHub did when the boss asked it to merge a pull request's base branch into its
/// branch (see [`GithubCredentials::update_plan_pull_branch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchUpdate {
    /// It merges the base in, with a merge commit.
    Updated,
    /// The base conflicts with the branch: the step's conflict round resolves it.
    Conflict,
    /// The branch's head isn't the ready head any more: someone else changed it.
    HeadMoved,
    /// GitHub said the branch doesn't exist ("Head ref does not exist", #2805): as when the
    /// pull request was merged or closed, and its branch deleted, meanwhile.
    HeadGone,
}

/// Has GitHub merge the base branch into the branch of pull request `number` of `slug`, only
/// while its head is still `head`. Any refusal other than a conflict, a moved head or a branch
/// that is gone fails with GitHub's message.
pub(crate) async fn update_pull_branch(
    api: &dyn crate::release_publish::GitHub,
    slug: &str,
    number: u64,
    head: &str,
) -> Result<BranchUpdate> {
    let endpoint = format!("repos/{slug}/pulls/{number}/update-branch");
    let body = serde_json::json!({ "expected_head_sha": head });
    let Err(error) = api.rest("PUT", &endpoint, Some(body)).await else {
        return Ok(BranchUpdate::Updated);
    };
    let said = format!("{error:#}").to_ascii_lowercase();
    if said.contains("merge conflict") {
        Ok(BranchUpdate::Conflict)
    } else if said.contains("expected head sha") {
        Ok(BranchUpdate::HeadMoved)
    } else if said.contains("head ref does not exist") {
        Ok(BranchUpdate::HeadGone)
    } else {
        Err(error)
    }
}

/// How often, and how many times, the boss looks for the merge GitHub's update-branch API makes.
const UPDATED_HEAD_LOOKS: (Duration, u32) = (Duration::from_secs(2), 5);

/// A merge commit that a pull request is at after GitHub was asked to merge its base branch in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdatedHead {
    pub head: String,
    /// The commit it merged into the earlier head.
    pub merged: String,
    /// The pull request's own branch, and the one it merges into.
    pub branch: String,
    pub base: String,
}

/// The head GitHub's update-branch API gave pull request `number` of `slug`, which was at `from`:
/// a merge commit on `from`. None when it has another head, or still none after a few looks.
/// Someone can push such a commit too: [`GithubCredentials::only_merged_base`] tells.
pub(crate) async fn updated_head(
    api: &dyn crate::release_publish::GitHub,
    slug: &str,
    number: u64,
    from: &str,
) -> Result<Option<UpdatedHead>> {
    let (every, looks) = UPDATED_HEAD_LOOKS;
    for look in 0..looks {
        if look > 0 {
            tokio::time::sleep(every).await;
        }
        let pull = api
            .rest("GET", &format!("repos/{slug}/pulls/{number}"), None)
            .await?;
        let head = pull["head"]["sha"]
            .as_str()
            .filter(|head| full_commit_id(head))
            .context("GitHub didn't report the pull request's head")?;
        if head.eq_ignore_ascii_case(from) {
            continue;
        }
        let commit = api
            .rest("GET", &format!("repos/{slug}/commits/{head}"), None)
            .await?;
        let parents: Vec<&str> = (commit["parents"].as_array().into_iter().flatten())
            .map(|parent| parent["sha"].as_str().unwrap_or_default())
            .collect();
        let [first, merged] = parents[..] else {
            return Ok(None);
        };
        if !first.eq_ignore_ascii_case(from) || !full_commit_id(merged) {
            return Ok(None);
        }
        let branch = |side: &str| {
            (pull[side]["ref"].as_str())
                .filter(|branch| safe_branch(branch))
                .map(str::to_owned)
                .context("GitHub didn't report the pull request's branches")
        };
        return Ok(Some(UpdatedHead {
            head: head.to_owned(),
            merged: merged.to_owned(),
            branch: branch("head")?,
            base: branch("base")?,
        }));
    }
    Ok(None)
}

/// Whether a pull request is open, merged or closed without a merge (#2805).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PullState {
    Open,
    /// Merged: `by_boss` by the boss's account at the ready head (a merge whose answer was
    /// lost), or by someone else.
    Merged {
        by_boss: bool,
    },
    /// Closed without a merge.
    Closed,
}

/// What [`GithubCredentials::merge_plan_pull`] did (#2496).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStart {
    /// GitHub merged the pull request.
    Merged,
    /// The base branch requires GitHub's merge queue: the pull request is in it, and the queue
    /// merges it once its checks pass there.
    Queued,
    /// A setting started to keep the merge with its owner meanwhile (#4620): the boss didn't ask
    /// for it.
    Kept,
}

/// Whether the boss may still make a merge by itself, by the settings as saved now (#4620): what
/// merges a pull request asks it right before it does.
pub type StillMay<'a> = &'a (dyn Fn() -> bool + Send + Sync);

/// Where a pull request the boss added to GitHub's merge queue is (see
/// [`GithubCredentials::merge_queue_state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueueState {
    /// In the queue.
    Queued,
    /// Merged: by the queue at the head the boss added, or by someone else at another head.
    Merged { by_boss: bool },
    /// Out of the queue unmerged, and why.
    Removed(String),
}

/// What the boss's merge of a pull request reads of it first.
struct PlanPullInfo {
    base: PullBase,
    title: String,
    messages: Vec<String>,
}

/// What [`GithubCredentials::merge_plan_pull`] says when GitHub didn't answer in time.
const MERGE_NO_ANSWER: &str = "GitHub didn't answer the merge request in 60 seconds";

/// A review thread someone with write access opened is unresolved, so the boss doesn't merge.
#[derive(Debug)]
pub(crate) struct OpenReviewThread;

impl std::fmt::Display for OpenReviewThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a review thread from someone with write access is unresolved")
    }
}

impl std::error::Error for OpenReviewThread {}

/// GitHub refused the boss's merge request, or didn't answer it (#1132): what it said.
#[derive(Debug)]
pub(crate) struct MergeRefusal {
    pub(crate) said: String,
}

impl MergeRefusal {
    pub(crate) fn new(said: impl Into<String>) -> Self {
        Self {
            said: crate::github_policy::in_words(&said.into()),
        }
    }

    /// Why GitHub refused, in a few words, when the refusal passes and the same merge may
    /// work moments later: the base branch moved while GitHub was merging, a server error
    /// or no answer, a secondary rate limit, or mergeability GitHub was still computing.
    /// `None` when it doesn't pass: a required review or check, a merge method the
    /// repository doesn't allow, a conflict, a head that moved, or anything else.
    pub(crate) fn passes(&self) -> Option<&'static str> {
        let said = self.said.to_ascii_lowercase();
        if crate::github_policy::Refusal::of(&self.said).is_some() {
            return None;
        }
        if said.contains("base branch was modified") {
            return Some("base branch was modified");
        }
        const STAYS: [&str; 13] = [
            "required",
            "approving review",
            "changes requested",
            "merge method",
            "not allowed",
            "prohibit",
            "conflict",
            "cleanly",
            "head branch was modified",
            "head was modified",
            "permission",
            "write access",
            "draft",
        ];
        if STAYS.iter().any(|stays| said.contains(stays)) {
            return None;
        }
        let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
        if has(&["secondary rate limit", "submitted too quickly"]) {
            Some("a secondary rate limit")
        } else if has(&["http 5", "server error", "something went wrong"]) {
            Some("a GitHub server error")
        } else if has(&["didn't answer", "timed out", "timeout"]) {
            Some("no answer in time")
        } else if has(&["not mergeable", "mergeability"]) {
            Some("GitHub was still checking whether it can be merged")
        } else {
            None
        }
    }
}

impl std::fmt::Display for MergeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.said == MERGE_NO_ANSWER {
            return f.write_str(&self.said);
        }
        write!(f, "GitHub refused to merge the pull request: {}", self.said)
    }
}

impl std::error::Error for MergeRefusal {}

pub(super) fn full_commit_id(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether `branch` is a plain branch name, safe in a REST path.
pub(super) fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with(['-', '/'])
        && !branch.ends_with('/')
        && !branch.contains("..")
        && !branch.contains(['?', '#', ' ', '\\', '%', '~', '^', ':', '*', '['])
}

fn check_plan_pull_branch(pr: &serde_json::Value, branch: &str) -> Result<()> {
    if pr["headRefName"].as_str() != Some(branch)
        || pr["isCrossRepository"].as_bool() != Some(false)
    {
        bail!("the pull request isn't for this step's branch");
    }
    Ok(())
}

/// Fails unless GitHub reports the pull request mergeable, not a draft, and clean: `CLEAN`, or
/// `UNSTABLE` when `replaced` says only a cancelled check run that another run of its job
/// replaced keeps it from `CLEAN` (#1717), or `BLOCKED` when `queue` says the base branch
/// requires its merge queue, which blocks a direct merge, and nothing else blocks it (#2496).
fn check_plan_pull_clean(pr: &serde_json::Value, replaced: bool, queue: bool) -> Result<()> {
    let clean = match pr["mergeStateStatus"].as_str() {
        Some("CLEAN") => true,
        Some("UNSTABLE") => replaced,
        Some("BLOCKED") => queue,
        _ => false,
    };
    if pr["mergeable"].as_str() != Some("MERGEABLE")
        || !clean
        || pr["isDraft"].as_bool() != Some(false)
    {
        bail!("GitHub didn't report the pull request as clean and mergeable");
    }
    Ok(())
}

/// The author of a fetched pull request head that still contains the signed work.
pub(crate) async fn pull_head_author(
    dir: &Path,
    signed: &str,
    head: &str,
) -> Result<Option<String>> {
    if !full_commit_id(signed) || !full_commit_id(head) {
        bail!("the signed work or the pull request's head isn't a full commit ID");
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", signed, head])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("running git merge-base")?;
    match out.status.code() {
        Some(0) => {
            let (ok, author) = local_git(dir, &["show", "-s", "--format=%an", head, "--"]).await?;
            if !ok {
                bail!("git couldn't read the head commit's author");
            }
            Ok(Some(author.trim().to_owned()))
        }
        Some(1) => Ok(None),
        _ => bail!(
            "git couldn't check the pull request's ancestry: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// The JSON answer of a `gh api` call that succeeded (`success`) or not, printing `stdout`
/// and `stderr`. A failure is `failed`, then GitHub's words; an answer that isn't JSON, or the
/// CLI failing to read JSON itself, is [`super::UNREADABLE`] instead (#3351), which passes.
fn gh_answer(
    success: bool,
    stdout: &[u8],
    stderr: &[u8],
    failed: &str,
) -> Result<serde_json::Value> {
    let said = String::from_utf8_lossy(stderr);
    if !success {
        if super::unparsable_json(&said) {
            return Err(super::unreadable(&said));
        }
        bail!("{failed}: {}", crate::github_policy::in_words(said.trim()));
    }
    serde_json::from_slice(stdout).map_err(|_| super::unreadable(&String::from_utf8_lossy(stdout)))
}

/// Whether `login` can be a GitHub account's login: letters, digits and hyphens (not first
/// or last), then for a managed user (Enterprise Managed Users) an underscore and its
/// enterprise's short code; at most 39 characters.
pub fn login_ok(login: &str) -> bool {
    let (handle, code) = match login.split_once('_') {
        Some((handle, code)) => (handle, Some(code)),
        None => (login, None),
    };
    login.len() <= 39
        && !handle.is_empty()
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !handle.starts_with('-')
        && !handle.ends_with('-')
        && code.is_none_or(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Why GitHub didn't ask a reviewer, in a few words: GitHub's message `said`, shortened when
/// it is one it is known to give.
fn reviewer_refusal(said: &str, slug: &str) -> String {
    if said.contains("not a collaborator") {
        format!("not a collaborator of {slug}")
    } else if said.contains("pull request author") {
        "the pull request's author".to_owned()
    } else if said.is_empty() {
        "GitHub didn't say why".to_owned()
    } else {
        said.trim_start_matches("gh: ").chars().take(200).collect()
    }
}

/// Whether pull request `pr`, as GitHub's API gives its `reviewDecision` and
/// `latestOpinionatedReviews`, has a review that asks for changes: GitHub decides none where
/// the repository requires no reviews, so a writer's latest review asking for changes counts
/// too.
fn asks_for_changes(pr: &serde_json::Value) -> bool {
    pr["reviewDecision"].as_str() == Some("CHANGES_REQUESTED")
        || pr["latestOpinionatedReviews"]["nodes"]
            .as_array()
            .is_some_and(|nodes| {
                nodes
                    .iter()
                    .any(|node| node["state"].as_str() == Some("CHANGES_REQUESTED"))
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writers_review_asking_for_changes_counts_where_github_decides_no_review() {
        let pr = |decision: serde_json::Value, states: &[&str]| {
            let nodes: Vec<serde_json::Value> = states
                .iter()
                .map(|state| serde_json::json!({ "state": state }))
                .collect();
            serde_json::json!({
                "reviewDecision": decision,
                "latestOpinionatedReviews": { "nodes": nodes },
            })
        };
        let null = serde_json::Value::Null;
        assert!(asks_for_changes(&pr("CHANGES_REQUESTED".into(), &[])));
        assert!(asks_for_changes(&pr(
            null.clone(),
            &["APPROVED", "CHANGES_REQUESTED"]
        )));
        assert!(!asks_for_changes(&pr(
            null.clone(),
            &["APPROVED", "COMMENTED"]
        )));
        assert!(!asks_for_changes(&pr("APPROVED".into(), &["APPROVED"])));
        assert!(!asks_for_changes(
            &serde_json::json!({ "reviewDecision": null })
        ));
    }

    /// How CI stands on a pull request the boss follows itself, for its step's card (#1399):
    /// from GitHub's rollup of its head's checks, a failure first, and Proofkin's own status
    /// alone isn't CI.
    #[test]
    fn a_pull_request_the_boss_follows_says_how_its_ci_stands() {
        use crate::protocol::Ci;
        let head = "a".repeat(40);
        let pr = |state: &str, checks: &[&str]| {
            let nodes: Vec<serde_json::Value> = checks
                .iter()
                .map(|name| serde_json::json!({ "context": name }))
                .collect();
            serde_json::json!({
                "headRefOid": head,
                "commits": { "nodes": [{ "commit": {
                    "oid": head,
                    "statusCheckRollup": { "state": state, "contexts": { "nodes": nodes } },
                } }] },
            })
        };
        let ci = |state: &str, checks: &[&str]| unattended_ci(&pr(state, checks));
        assert_eq!(ci("SUCCESS", &[]), Ci::NotStarted);
        assert_eq!(ci("SUCCESS", &["proofkin"]), Ci::NotStarted);
        assert_eq!(ci("PENDING", &["proofkin", "build"]), Ci::Pending);
        assert_eq!(ci("EXPECTED", &["build"]), Ci::Pending);
        assert_eq!(ci("FAILURE", &["build", "lint"]), Ci::Failing);
        assert_eq!(ci("ERROR", &["build"]), Ci::Failing);
        assert_eq!(ci("SUCCESS", &["proofkin", "build"]), Ci::Passing);
        assert_eq!(unattended_ci(&serde_json::Value::Null), Ci::NotStarted);
        // Issue #1623: a check run with its conclusion and when it completed has finished.
        let mut finished = pr("PENDING", &[]);
        let rollup = &mut finished["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
        rollup["contexts"]["nodes"] = serde_json::json!([{
            "name": "changes", "status": "IN_PROGRESS", "conclusion": "SUCCESS",
            "completedAt": "2026-12-08T21:43:28Z",
        }]);
        assert_eq!(unattended_ci(&finished), Ci::Passing);
    }

    #[test]
    fn only_merge_refusals_that_pass_are_retried() {
        for (said, passes) in [
            (
                "GraphQL: Base branch was modified. Review and try the merge again. \
                 (mergePullRequest)",
                Some("base branch was modified"),
            ),
            (
                "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
                Some("a GitHub server error"),
            ),
            (MERGE_NO_ANSWER, Some("no answer in time")),
            (
                "GraphQL: You have exceeded a secondary rate limit.",
                Some("a secondary rate limit"),
            ),
            (
                "GraphQL: Pull Request is not mergeable (mergePullRequest)",
                Some("GitHub was still checking whether it can be merged"),
            ),
            (
                "GraphQL: At least 1 approving review is required by reviewers with write \
                 access. (mergePullRequest)",
                None,
            ),
            ("GraphQL: Required status check \"ci\" is expected.", None),
            (
                "GraphQL: Merge commits are not allowed on this repository.",
                None,
            ),
            ("GraphQL: Pull Request has merge conflicts", None),
            (
                "GraphQL: Head branch was modified. Review and try the merge again.",
                None,
            ),
            ("write access required", None),
            ("could not resolve to a repository", None),
        ] {
            assert_eq!(MergeRefusal::new(said).passes(), passes, "{said}");
        }
    }

    #[test]
    fn reviewers_are_github_logins_and_a_refusal_says_why_in_a_few_words() {
        for ok in [
            "octocat",
            "a",
            "mc-belton",
            "A1-b2",
            "mona-cat_octo",
            "beltoalb_microsoft",
        ] {
            assert!(login_ok(ok), "{ok}");
        }
        let long = "a".repeat(40);
        for bad in [
            "",
            "-x",
            "x-",
            "_x",
            "x_",
            "a_b_c",
            "a-_b",
            "a_b-c",
            "a.b",
            "a b",
            "@x",
            long.as_str(),
        ] {
            assert!(!login_ok(bad), "{bad}");
        }
        assert_eq!(
            reviewer_refusal(
                "Reviews may only be requested from collaborators. One or more of the users or teams you specified is not a collaborator of the acme/app repository.",
                "acme/app"
            ),
            "not a collaborator of acme/app"
        );
        assert_eq!(
            reviewer_refusal(
                "Review cannot be requested from pull request author.",
                "acme/app"
            ),
            "the pull request's author"
        );
        assert_eq!(reviewer_refusal("", "acme/app"), "GitHub didn't say why");
        assert_eq!(
            reviewer_refusal("gh: Not Found (HTTP 404)", "acme/app"),
            "Not Found (HTTP 404)"
        );
    }

    /// GitHub as it answers for a pull request, at each of `heads` in turn and then at the last,
    /// and for a commit, with `parents`.
    struct Updated {
        heads: std::sync::Mutex<std::collections::VecDeque<String>>,
        parents: Vec<String>,
    }

    #[async_trait::async_trait]
    impl crate::tracker::Api for Updated {
        async fn graphql(&self, _: &str, _: serde_json::Value) -> Result<crate::tracker::Reply> {
            anyhow::bail!("not asked")
        }
    }

    #[async_trait::async_trait]
    impl crate::release_publish::GitHub for Updated {
        async fn rest(
            &self,
            method: &str,
            endpoint: &str,
            _: Option<serde_json::Value>,
        ) -> Result<serde_json::Value> {
            assert_eq!(method, "GET");
            if endpoint == "repos/acme/app/pulls/7" {
                let mut heads = self.heads.lock().unwrap();
                let head = match heads.len() {
                    1 => heads[0].clone(),
                    _ => heads.pop_front().unwrap(),
                };
                return Ok(serde_json::json!({
                    "head": { "sha": head, "ref": "p2p/boss/1" },
                    "base": { "ref": "main" },
                }));
            }
            assert!(endpoint.starts_with("repos/acme/app/commits/"));
            let parents = self.parents.iter();
            let parents = parents.map(|sha| serde_json::json!({ "sha": sha }));
            Ok(serde_json::json!({ "parents": parents.collect::<Vec<_>>() }))
        }

        async fn download(&self, _: &str) -> Result<Vec<u8>> {
            anyhow::bail!("not asked")
        }
    }

    /// Issue #4770: GitHub makes the merge its update-branch API was asked for a moment later.
    /// Only a merge commit on the head it was asked at is that merge, not a commit someone pushed
    /// meanwhile.
    #[tokio::test(start_paused = true)]
    async fn the_updated_head_is_only_a_merge_on_the_head_it_was_asked_at() {
        let id = |digit: &str| digit.repeat(40);
        let (from, new, main) = (id("a"), id("b"), id("c"));
        let updated = async |heads: &[&String], parents: &[&String]| {
            let api = Updated {
                heads: std::sync::Mutex::new(heads.iter().map(|head| (*head).clone()).collect()),
                parents: parents.iter().map(|parent| (*parent).clone()).collect(),
            };
            updated_head(&api, "acme/app", 7, &from).await.unwrap()
        };
        let moved = [&from, &from, &new];
        let merge = UpdatedHead {
            head: new.clone(),
            merged: main.clone(),
            branch: "p2p/boss/1".into(),
            base: "main".into(),
        };
        assert_eq!(updated(&moved, &[&from, &main]).await, Some(merge));
        assert_eq!(updated(&moved, &[&from]).await, None, "a push");
        assert_eq!(updated(&moved, &[&main, &from]).await, None);
        assert_eq!(updated(&[&from], &[&from, &main]).await, None, "none yet");
    }

    /// The merge checks' head-to-base comparison when gh's answer isn't JSON (#3351): a
    /// half-written answer, or a gh that failed reading JSON itself, is "gh's answer couldn't
    /// be read", which passes, and the check asks again and goes on with the next answer,
    /// saying why it waits. A real refusal to compare still names the comparison, and isn't
    /// asked again.
    #[tokio::test(start_paused = true)]
    async fn an_unreadable_gh_answer_to_a_merge_check_is_its_own_error_and_is_asked_again() {
        const FAILED: &str = "GitHub couldn't compare the pull request's head to its base branch";
        let crashed = b"<anonymous_script>:1\n{\"args\":[\"api\"],\"cwd\":\"C:\\\\\n\n\
            SyntaxError: Expected ',' or '}' after property value in JSON at position 42\n";
        let answers: [(bool, &[u8], &[u8]); 2] = [
            (true, b"{\"status\":\"ahead\",\"behind_by\":", b""),
            (false, b"", crashed),
        ];
        for (success, stdout, stderr) in answers {
            let error = gh_answer(success, stdout, stderr, FAILED).unwrap_err();
            let words = format!("{error:#}");
            assert!(words.starts_with(crate::github::UNREADABLE), "{words}");
            assert!(!words.contains(FAILED), "{words}");
            assert!(!words.contains('\n'), "{words}");
            assert_eq!(
                Transient::of(&words),
                Some(Transient::Unreadable),
                "{words}"
            );
        }
        let refused = gh_answer(false, b"", b"gh: Not Found (HTTP 404)\n", FAILED).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.starts_with(FAILED), "{refused}");
        assert_eq!(Transient::of(&refused), None);

        let notes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = std::sync::Arc::clone(&notes);
        let report = Box::new(move |note| noted.lock().unwrap().push(note));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let compare = || async {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let answer = if call == 0 {
                gh_answer(false, b"", crashed, FAILED)
            } else {
                gh_answer(true, b"{\"behind_by\":0}", b"", FAILED)
            };
            answer.map(|answer| answer["behind_by"].as_u64() != Some(0))
        };
        let behind = crate::github::PUSH_PROGRESS
            .scope(report, retry_transient(Repeat::Safe, compare))
            .await;
        assert!(!behind.unwrap());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            *notes.lock().unwrap(),
            ["a call to GitHub failed (gh's answer couldn't be read); trying again in 5 s"]
        );
        let refuse = || async { gh_answer(false, b"", b"gh: Not Found (HTTP 404)", FAILED) };
        let refused = retry_transient(Repeat::Safe, refuse).await.unwrap_err();
        assert!(format!("{refused:#}").starts_with(FAILED));
    }
}
