//! A release run's narrow alternative to a model review of its bump.

use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail, ensure};
use regex::Regex;

use crate::agent::{Agent, ApprovalAsk, ApprovalSteps, PeerInfo};
use crate::audit::AuditEntry;
use crate::evidence::EvidenceKind;
use crate::github::Repo;
use crate::llm::{Access, LlmTask, Provider};
use crate::plan::{RunContext, Step, StepState};
use crate::pulls::PullRequestAsk;
use crate::release_publish::{Gate, protected};
use crate::repo_account::{Cli, RepoRef, github_for};
use crate::repo_lessons::release_flow::may_bump;
use crate::repo_lessons::{full_commit, git, has_commit};
use crate::signoff_changes::signed_patch;
use crate::upgrade::Version;

/// The repository and version transition the boss chose for one local `approve @me`
/// step. This isn't a plan option: the work being signed can't opt itself in.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReleaseBump {
    pub repository: RepoRef,
    pub signoff: String,
    pub old: Version,
    pub new: Version,
}

/// A version edit's package, and the lines its hunk had before it.
struct VersionEdit<'a> {
    name: &'a str,
    /// The hunk's first line in the file, from 0.
    start: usize,
    lines: Vec<&'a str>,
    /// Where in `lines` the package's table starts.
    table: usize,
}

impl VersionEdit<'_> {
    /// A hunk can end before the entry's `source`. Read the whole entry in the base's
    /// Cargo.lock: Cargo writes just these lines for a package of the repository itself.
    fn ensure_local(&self, lock: &str) -> Result<()> {
        let lines: Vec<_> = lock.split('\n').collect();
        ensure!(
            lines.get(self.start..self.start + self.lines.len()) == Some(self.lines.as_slice()),
            "the patch doesn't match Cargo.lock at its signed base"
        );
        let local = |line: &str| {
            line.is_empty()
                || line == "]"
                || ["name = \"", "version = \"", "dependencies = [", " \""]
                    .iter()
                    .any(|start| line.starts_with(start))
        };
        let other = lines[self.start + self.table + 1..]
            .iter()
            .take_while(|line| !line.starts_with('['))
            .find(|line| !local(line));
        if let Some(line) = other {
            bail!("the Cargo.lock change isn't in a local package: its entry has {line:?}");
        }
        Ok(())
    }
}

/// Cargo.lock at the signed base, from the boss's own clone.
async fn base_lock(profile: &crate::Profile, repo: &Repo, base: &str) -> Result<String> {
    ensure!(full_commit(base), "the signed base isn't a full commit id");
    if !has_commit(&repo.path, base).await {
        github_for(profile, &repo.host, &repo.slug, &Cli::gh())
            .await?
            .fetched_branch_head(repo)
            .await?;
    }
    git(&repo.path, &["show", &format!("{base}:Cargo.lock")])
        .await
        .context("could not read Cargo.lock at the signed base")
}

/// Whether the run of a release's bump may still open or merge its pull request (#4742), asked
/// right before each: about this boss's own link of the bump's `folder`, whatever its peer says
/// the folder is, and about `target`, the host and repository the write goes to. A folder that
/// isn't linked here is refused, whatever the target.
pub(super) fn permitted(
    profile: &crate::Profile,
    folder: Option<&str>,
    target: Option<(&str, &str)>,
) -> Result<()> {
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    let linked = folder
        .map(|name| repos.get(name))
        .transpose()?
        .map(|repo| (repo.host.as_str(), repo.slug.as_str()));
    ensure!(
        linked.or(target).is_some(),
        "the repository this release's bump goes to isn't known"
    );
    for (host, slug) in linked.into_iter().chain(target) {
        may_bump(profile, host, slug)?;
    }
    Ok(())
}

/// Refuses GitHub's merge queue the bump of a release of the protected `slug` on `host`
/// (#4742): the queue merges it later on its own, also once its owner took the permission back
/// or this boss stopped.
pub(super) fn may_queue(profile: &crate::Profile, host: &str, slug: &str) -> Result<()> {
    ensure!(
        !Gate::find(profile, host, slug)?.protects(slug),
        "{}: GitHub's merge queue would merge this bump later on its own, also after its owner \
         took the permission back, so the boss doesn't add it",
        protected(slug)
    );
    Ok(())
}

/// Refuses `step`, sent to `peer`, its pull request when `ctx` is the run of a release's bump
/// (see [`RunContext::release`]) that isn't [`permitted`].
pub(super) fn may_open(ctx: &RunContext, step: &Step, peer: &PeerInfo) -> Result<()> {
    if !ctx.release {
        return Ok(());
    }
    let profile = ctx
        .owner_profile
        .as_ref()
        .context("only the boss's own run may open the pull request of a release's bump")?;
    let shared = peer
        .shares
        .iter()
        .find(|share| step.share.as_ref() == Some(&share.name));
    let target = shared.and_then(|share| share.repo_parts());
    permitted(profile, step.share.as_deref(), target)
}

impl ReleaseBump {
    pub(crate) fn ensure_enabled(
        &self,
        profile: &crate::Profile,
        name: Option<&str>,
    ) -> Result<Repo> {
        may_bump(profile, &self.repository.host, &self.repository.slug)?;
        let linked = crate::github::RepoStore::load(&profile.repos_path())?;
        let folder = linked.get(name.context("missing bump folder")?)?;
        ensure!(
            folder.host.eq_ignore_ascii_case(&self.repository.host)
                && folder.slug.eq_ignore_ascii_case(&self.repository.slug)
                && crate::repo_lessons::release_auto::Settings::read(profile, folder)?.enabled,
            "automatic releases are off for this repository"
        );
        Ok(folder.clone())
    }

    /// Its pull request gets no model round when its CI fails: the release re-runs the failed
    /// jobs and has main fixed (#4743), so no fix of CI is ever put on the bump's branch.
    pub(crate) fn leaves_ci_to_the_release(&self, ask: &mut PullRequestAsk) {
        ask.ci_off = true;
    }

    pub(crate) fn audit(
        &self,
        agent: &Agent,
        task: u64,
        ask: &ApprovalAsk,
        origin: &str,
        steps: &ApprovalSteps,
        decision: &Result<String>,
    ) -> AuditEntry {
        // Task audit rows require a provider. Use the bump worker's, not a review model.
        let provider = steps
            .iter()
            .find_map(|(_, step)| match step {
                StepState::Done {
                    evidence: Some(e), ..
                } => e.provider,
                _ => None,
            })
            .unwrap_or(Provider::Copilot);
        let mut entry = AuditEntry::from_result(
            agent.name(),
            &agent.id(),
            task,
            &LlmTask::new(provider, &ask.text),
            decision.is_ok().then_some(Access::ReadOnly),
            decision.as_ref().map(|_| ()),
            std::time::SystemTime::now(),
        );
        let (verb, reason) = match decision {
            Ok(note) => ("approved", note.clone()),
            Err(error) => ("refused", error.to_string()),
        };
        entry.share.clear();
        entry.origin = Some(format!(
            "{origin}: release bump for {} {verb}",
            self.repository
        ));
        entry.approval_note = Some(reason);
        entry
    }

    pub(crate) async fn check(
        &self,
        agent: &Agent,
        steps: &ApprovalSteps,
        profile: &crate::Profile,
    ) -> Result<String> {
        let [(_, state)] = steps.as_ref() else {
            bail!("the release sign-off must cover just the bump step");
        };
        let patch = signed_patch(state)
            .ok_or_else(|| anyhow!("no signed release patch"))?
            .map_err(|why| anyhow!("{why}"))?;
        let StepState::Done {
            evidence: Some(evidence),
            ..
        } = state
        else {
            bail!("no signed release task");
        };
        ensure!(
            evidence.kind == EvidenceKind::Task && evidence.requester_id == agent.id().to_string(),
            "the bump isn't a task signed for this boss"
        );
        let git = evidence
            .git
            .as_ref()
            .expect("signed_patch checked the commit");
        ensure!(
            git.files == ["Cargo.lock", "Cargo.toml"] || git.files == ["Cargo.toml", "Cargo.lock"],
            "the signed file list isn't just Cargo.toml and Cargo.lock"
        );
        let peers = agent.peers();
        let repository = peers
            .iter()
            .find(|p| p.id.to_string() == evidence.signer_id)
            .and_then(|p| {
                p.shares
                    .iter()
                    .find(|s| Some(&s.name) == evidence.share.as_ref())
            })
            .and_then(|s| s.repo_parts());
        ensure!(
            repository.is_some_and(
                |(host, slug)| host.eq_ignore_ascii_case(&self.repository.host)
                    && slug.eq_ignore_ascii_case(&self.repository.slug)
            ),
            "the signed folder isn't known to be in the release repository"
        );
        let lock = self.check_patch(patch)?;
        // A running plan can outlive a settings change (including across a restart).
        let folder = self.ensure_enabled(profile, evidence.share.as_deref())?;
        lock.ensure_local(&base_lock(profile, &folder, &git.base).await?)?;
        let digest = git
            .patch_sha256
            .as_deref()
            .expect("signed_patch checked the hash");
        Ok(format!(
            "Release bump for {}: only the package version in Cargo.toml and Cargo.lock \
             changed from {} to {}. Patch SHA-256: {digest}.",
            self.repository, self.old, self.new
        ))
    }

    /// The Cargo.lock edit of a patch that changes just the version in both files.
    fn check_patch<'a>(&self, patch: &'a str) -> Result<VersionEdit<'a>> {
        ensure!(self.old < self.new, "the release version must increase");
        ensure!(
            patch.len() <= crate::worktree::MAX_PATCH_BYTES && patch.ends_with('\n'),
            "the release patch is incomplete or too large"
        );
        let (first, second) = patch
            .strip_prefix("diff --git ")
            .and_then(|s| s.strip_suffix('\n'))
            .and_then(|s| s.split_once("\ndiff --git "))
            .ok_or_else(|| anyhow!("expected changes to exactly Cargo.toml and Cargo.lock"))?;
        let (manifest, lock) = if first.starts_with("a/Cargo.toml ") {
            (first, second)
        } else {
            (second, first)
        };
        let name = self.package(manifest, "Cargo.toml")?.name;
        let lock = self.package(lock, "Cargo.lock")?;
        ensure!(
            lock.name == name,
            "the Cargo.lock version belongs to another package"
        );
        Ok(lock)
    }

    /// Consume a whole Git file diff, not just its +/- lines. This rules out mode changes,
    /// renames, extra hunks and unrecognised metadata as well as extra edits.
    fn package<'a>(&self, file: &'a str, path: &str) -> Result<VersionEdit<'a>> {
        static INDEX: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^index [0-9a-f]{4,64}\.\.[0-9a-f]{4,64} 100644$").unwrap()
        });
        static HUNK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"^@@ -([1-9][0-9]*),([1-9][0-9]*) \+([1-9][0-9]*),([1-9][0-9]*) @@(?: .*)?$",
            )
            .unwrap()
        });
        let mut lines = file.split('\n');
        ensure!(
            lines.next() == Some(format!("a/{path} b/{path}").as_str())
                && lines.next().is_some_and(|line| INDEX.is_match(line))
                && lines.next() == Some(format!("--- a/{path}").as_str())
                && lines.next() == Some(format!("+++ b/{path}").as_str()),
            "expected only a regular file edit to {path}"
        );
        let hunk = lines
            .next()
            .and_then(|line| HUNK.captures(line))
            .ok_or_else(|| anyhow!("expected one version hunk in {path}"))?;
        let body: Vec<_> = lines.collect();
        let invalid = || {
            anyhow!(
                "expected only the version change from {} to {} in {path}",
                self.old,
                self.new
            )
        };
        let at = body
            .iter()
            .position(|line| !line.starts_with(' '))
            .ok_or_else(invalid)?;
        let (before, change) = body.split_at(at);
        let [removed, added, after @ ..] = change else {
            return Err(invalid());
        };
        ensure!(
            hunk[1] == hunk[3]
                && hunk[2] == hunk[4]
                && hunk[2] == (body.len() - 1).to_string()
                && *removed == format!("-version = \"{}\"", self.old)
                && *added == format!("+version = \"{}\"", self.new)
                && after.iter().all(|line| line.starts_with(' ')),
            invalid()
        );
        let [prefix @ .., table, name] = before else {
            bail!("missing package context in {path}");
        };
        if path == "Cargo.toml" {
            ensure!(
                *table == " [package]"
                    && &hunk[1] == "1"
                    && prefix
                        .iter()
                        .all(|s| s.trim().is_empty() || s.trim_start().starts_with('#')),
                "the Cargo.toml change isn't in the root package"
            );
        } else {
            ensure!(
                *table == " [[package]]"
                    && !after
                        .iter()
                        .take_while(|s| **s != " [[package]]")
                        .any(|s| s.trim_start().starts_with("source")),
                "the Cargo.lock change isn't in a local package"
            );
        }
        let name = name
            .strip_prefix(" name = \"")
            .and_then(|s| s.strip_suffix('"'))
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
            .ok_or_else(|| anyhow!("missing package name in {path}"))?;
        // Every line but the added one was there before, after its one-byte mark.
        let old = before.iter().chain([removed]).chain(after);
        Ok(VersionEdit {
            name,
            start: hunk[1].parse::<usize>()? - 1,
            lines: old.map(|line| &line[1..]).collect(),
            table: prefix.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::audit::{AuditLog, Outcome};
    use crate::evidence::{Evidence, GitCommit, sha256_hex};
    use crate::owner_keeps::{DelegateKept, KeepsChange};
    use crate::plan::pull_requests::{delegated_review, note_finished};
    use crate::plan::testing::{any_peer, boss_with};
    use crate::plan::{Plan, RunContext, ancestors};
    use crate::profile::Profile;
    use crate::repo_lessons::release_flow::tests::{protected_bump, turn_off};
    use crate::test_peers::TestPeer;

    const PATCH: &str = r#"diff --git a/Cargo.lock b/Cargo.lock
index 1234567..2345678 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -51,5 +51,5 @@ checksum = "abc"
 [[package]]
 name = "widget"
-version = "1.2.3"
+version = "1.2.4"
 dependencies = [
  "other",
diff --git a/Cargo.toml b/Cargo.toml
index 3456789..4567890 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,4 +1,4 @@
 [package]
 name = "widget"
-version = "1.2.3"
+version = "1.2.4"
 edition = "2024"
"#;

    fn bump() -> ReleaseBump {
        ReleaseBump {
            repository: RepoRef::parse("example/widgets").unwrap(),
            signoff: "ok".into(),
            old: "1.2.3".parse().unwrap(),
            new: "1.2.4".parse().unwrap(),
        }
    }

    #[test]
    fn a_bump_refuses_another_line_even_in_the_same_hunk() {
        let extra = PATCH.replace(" edition", "-edition = \"2021\"\n+edition");
        assert!(bump().check_patch(&extra).is_err());
        let mode = PATCH.replace("index 345", "old mode 100644\nnew mode 100755\nindex 345");
        assert!(bump().check_patch(&mode).is_err());
        let extra_hunk = format!("{PATCH}@@ -20 +20 @@\n-old\n+new\n");
        assert!(bump().check_patch(&extra_hunk).is_err());
    }

    #[test]
    fn a_bump_requires_both_cargo_files_and_no_other_file() {
        let (lock, _) = PATCH.split_once("diff --git a/Cargo.toml").unwrap();
        assert!(bump().check_patch(lock).is_err());
        let extra = format!("{PATCH}diff --git a/x b/x\nnew file mode 100644\n");
        assert!(bump().check_patch(&extra).is_err());
        assert!(
            bump()
                .check_patch(&PATCH.replace("Cargo.toml", "sub/Cargo.toml"))
                .is_err()
        );
    }

    #[test]
    fn a_bump_requires_the_expected_old_and_new_versions_in_both_files() {
        for version in ["1.2.3", "1.2.4"] {
            assert!(
                bump()
                    .check_patch(&PATCH.replacen(version, "1.2.5", 1))
                    .is_err()
            );
            assert!(
                bump()
                    .check_patch(&PATCH.replace(version, "1.2.5"))
                    .is_err()
            );
        }
        let mut downgrade = bump();
        downgrade.new = "1.2.2".parse().unwrap();
        assert!(
            downgrade
                .check_patch(&PATCH.replace("1.2.4", "1.2.2"))
                .is_err()
        );
    }

    #[test]
    fn a_bump_refuses_another_package_or_ambiguous_package_context() {
        for patch in [
            PATCH.replacen("widget", "other", 1),
            PATCH.replace(" [package]", " [dependencies.widget]"),
            PATCH.replace(" [[package]]", " # [[package]]"),
            PATCH.replace(" dependencies = [", " source = \"registry+example\""),
        ] {
            assert!(bump().check_patch(&patch).is_err(), "{patch}");
        }
    }

    /// Cargo.lock where PATCH's hunk expects its package, then `rest`.
    fn lock(rest: &str) -> String {
        format!(
            "{}[[package]]\nname = \"widget\"\nversion = \"1.2.3\"\ndependencies = [\n \"other\",\n{rest}",
            "\n".repeat(50)
        )
    }

    #[test]
    fn a_bump_refuses_a_registry_package_whose_source_is_outside_the_hunk() {
        let next = "\n[[package]]\nname = \"other\"\nsource = \"registry+example\"\n";
        let own = lock(&format!("]\n{next}"));
        let release = bump();
        let edit = release.check_patch(PATCH).unwrap();
        edit.ensure_local(&own).unwrap();
        for other in [
            lock(&format!("]\nsource = \"registry+example\"\n{next}")),
            lock(&format!("]\n# One\n# Two\n# Three\nsource = \"x\"\n{next}")),
            lock(&format!("]\n\"source\" = \"registry+example\"\n{next}")),
        ] {
            let error = edit.ensure_local(&other).unwrap_err().to_string();
            assert!(error.contains("local package"), "{error}");
        }
        let moved = edit.ensure_local(&own[1..]).unwrap_err().to_string();
        assert!(moved.contains("signed base"), "{moved}");
    }

    /// A clone in `dir` whose only commit has `lock`; its id.
    async fn clone_with(dir: &std::path::Path, lock: &str) -> String {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("Cargo.lock"), lock).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@example.invalid"],
            &["config", "core.autocrlf", "false"],
            &["add", "Cargo.lock"],
            &["commit", "--no-gpg-sign", "-m", "base"],
        ] {
            git(dir, args).await.unwrap();
        }
        let head = git(dir, &["rev-parse", "HEAD"]).await.unwrap();
        head.trim().to_owned()
    }

    const WORKER: &str = r#"{ "name": "worker", "trust": { "own": true },
        "hello": { "capabilities": ["copilot"],
            "shares": [{ "name": "app", "repo": "example/widgets", "access": "workspace-write" }] },
        "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }] }"#;

    fn signed(boss: iroh::EndpointId, base: &str, patch: &str) -> StepState {
        let key = serde_json::from_str::<TestPeer>(WORKER).unwrap().key();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", key.public(), boss, 7);
        evidence.provider = Some(Provider::Codex);
        evidence.share = Some("app".into());
        evidence.repo = Some("example/widgets".into());
        evidence.git = Some(GitCommit {
            branch: "release".into(),
            base: base.into(),
            commit: Some("head".into()),
            files: vec!["Cargo.lock".into(), "Cargo.toml".into()],
            patch_sha256: Some(sha256_hex(patch.as_bytes())),
            merged: None,
            left_out: Vec::new(),
        });
        StepState::Done {
            peer: "worker".into(),
            output: "bumped".into(),
            evidence: Some(evidence.sign("bumped", &key)),
            verified: true,
            patch: Some(patch.into()),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    impl ReleaseBump {
        pub(crate) async fn sign_test_bump(
            &self,
            profile: &Profile,
            text: &str,
            run: &str,
            patch: &str,
        ) {
            let worker = WORKER.replace("example/widgets", &self.repository.slug);
            let agent = boss_with(&worker).await;
            let plan = Plan::parse(text).unwrap();
            let ctx = RunContext {
                owner_profile: Some(profile.clone()),
                run_id: Some(run.into()),
                release_bump: Some(self.clone()),
                ..Default::default()
            };
            let review = delegated_review(
                &plan,
                &plan.steps[1],
                &ancestors(&plan, "ok"),
                &ctx,
                &[],
                &Default::default(),
            )
            .unwrap();
            let folder = self.ensure_enabled(profile, Some("app")).unwrap();
            let base = git(&folder.path, &["rev-parse", "HEAD^"]).await.unwrap();
            let steps = vec![("bump".into(), signed(agent.id(), base.trim(), patch))].into();
            let answer = tokio::time::timeout(
                Duration::from_secs(30),
                agent.ask_approval(
                    None,
                    agent.new_task_id(),
                    &ApprovalAsk::default(),
                    false,
                    Some(steps),
                    Some(review),
                    None,
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(answer.ok && answer.evidence.unwrap().delegated);
            assert!(answer.output.contains(&sha256_hex(patch.as_bytes())));
            agent.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_repository_that_keeps_sign_offs_leaves_a_bump_to_its_owner() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let keep = KeepsChange {
            delegate: Some(DelegateKept::Off),
            ..Default::default()
        };
        crate::repo_settings::change_keeps(&profile, "github.com/example/widgets", keep).unwrap();
        let agent = boss_with(WORKER).await;
        let plan = Plan::parse("bump @worker:app Bump\nok after bump approve @me Check").unwrap();
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            run_id: Some("release".into()),
            release_bump: Some(bump()),
            ..Default::default()
        };
        let review = delegated_review(
            &plan,
            &plan.steps[1],
            &ancestors(&plan, "ok"),
            &ctx,
            &[],
            &Default::default(),
        )
        .unwrap();
        assert!(review.release_bump.is_some());
        let steps = vec![("bump".into(), signed(agent.id(), "base", PATCH))].into();
        let ask = ApprovalAsk::default();
        let pending = agent.ask_approval(
            None,
            agent.new_task_id(),
            &ask,
            false,
            Some(steps),
            Some(review),
            None,
        );
        tokio::pin!(pending);
        assert!(futures_util::poll!(&mut pending).is_pending());
        let request = agent.approvals().pop().unwrap();
        assert_eq!(
            request.delegation_error.as_deref(),
            Some(
                "The owner signs off: repository github.com/example/widgets keeps sign-offs \
                 with the owner."
            )
        );
        agent.answer_approval(request.id, true, "").await.unwrap();
        let answer = pending.await.unwrap();
        assert!(answer.ok && !answer.evidence.unwrap().delegated);
        let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
        assert!(audit.is_empty(), "the bump wasn't refused: {audit:?}");
        agent.shutdown().await;
    }

    /// Issue #4620: a step beside the sign-off counts in the repository it ran in once it is
    /// done, not in the one its folder is linked to now, here unknown as its peer is offline; the
    /// waiting sign-off then finds by itself that nothing keeps it any more.
    #[tokio::test]
    async fn a_waiting_sign_off_goes_by_where_a_parallel_step_ran_once_it_is_done() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let keep = KeepsChange {
            delegate: Some(DelegateKept::Off),
            ..Default::default()
        };
        crate::repo_settings::change_keeps(&profile, "github.com/example/kept", keep).unwrap();
        let agent = boss_with(WORKER).await;
        let text = "a @worker:app Build\nside @offline:app Side\nok after a approve @me Check";
        let plan = Plan::parse(text).unwrap();
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..Default::default()
        };
        let finished = crate::signoff::FinishedSteps::default();
        let earlier = ancestors(&plan, "ok");
        let review = delegated_review(&plan, &plan.steps[2], &earlier, &ctx, &[], &finished);
        let done = signed(agent.id(), "base", PATCH);
        let ask = ApprovalAsk::default();
        let pending = agent.ask_approval(
            None,
            agent.new_task_id(),
            &ask,
            false,
            Some(vec![("a".into(), done.clone())].into()),
            review,
            None,
        );
        tokio::pin!(pending);
        assert!(futures_util::poll!(&mut pending).is_pending());
        let why = || agent.approvals().pop().unwrap().delegation_error.unwrap();
        assert!(why().contains("isn't known"), "{}", why());

        let states = [("a".to_owned(), done.clone()), ("side".to_owned(), done)];
        note_finished(&finished, &plan, &states.into());
        let let_go = async {
            while why() != "delegated sign-offs are off" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            answer = &mut pending => panic!("nobody answered: {}", answer.is_ok()),
            said = tokio::time::timeout(Duration::from_secs(30), let_go) => said.unwrap(),
        }
        agent.shutdown().await;
    }

    /// Turns the automatic releases of `repo` on or off.
    fn enable(profile: &Profile, repo: &crate::github::Repo, enabled: bool) {
        crate::repo_lessons::release_auto::Change {
            enabled: Some(enabled),
            ..Default::default()
        }
        .save(
            profile,
            repo,
            &crate::repo_lessons::By {
                name: "owner".into(),
                id: "id".into(),
            },
            "test",
        )
        .unwrap();
    }

    /// example/widgets, which releases by itself, linked to a clone in `home`; and its base.
    async fn releasing(profile: &Profile, home: &std::path::Path) -> (crate::github::Repo, String) {
        let repo = crate::github::Repo {
            name: "app".into(),
            host: "github.com".into(),
            slug: "example/widgets".into(),
            path: home.join("app"),
            branch: "main".into(),
        };
        crate::github::RepoStore {
            repos: vec![repo.clone()],
        }
        .save(&profile.repos_path())
        .unwrap();
        enable(profile, &repo, true);
        let base = clone_with(&repo.path, &lock("]\n")).await;
        (repo, base)
    }

    /// The check of a bump may fetch from its host: a setting made meanwhile still counts.
    #[tokio::test]
    async fn a_setting_made_while_a_bump_is_checked_leaves_it_to_its_owner() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let (_, base) = releasing(&profile, home.path()).await;
        let agent = boss_with(WORKER).await;
        let plan = Plan::parse("bump @worker:app Bump\nok after bump approve @me Check").unwrap();
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            run_id: Some("release".into()),
            release_bump: Some(bump()),
            ..Default::default()
        };
        let review = delegated_review(
            &plan,
            &plan.steps[1],
            &ancestors(&plan, "ok"),
            &ctx,
            &[],
            &Default::default(),
        )
        .unwrap();
        let steps = vec![("bump".into(), signed(agent.id(), &base, PATCH))].into();
        let ask = ApprovalAsk::default();
        let pending = agent.ask_approval(
            None,
            agent.new_task_id(),
            &ask,
            false,
            Some(steps),
            Some(review),
            None,
        );
        tokio::pin!(pending);
        // It waits for git in the check, so the settings were read before it.
        assert!(futures_util::poll!(&mut pending).is_pending());
        let request = agent.approvals().pop().unwrap();
        assert_eq!(request.delegation_error, None);
        let keep = KeepsChange {
            delegate: Some(DelegateKept::Off),
            ..Default::default()
        };
        crate::repo_settings::change_keeps(&profile, "github.com/example/widgets", keep).unwrap();
        let told = async {
            loop {
                let request = agent.approvals().pop().unwrap();
                if let Some(why) = request.delegation_error {
                    break why;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let why = tokio::select! {
            answer = &mut pending => panic!("signed without its owner: {}", answer.is_ok()),
            why = tokio::time::timeout(Duration::from_secs(30), told) => why.unwrap(),
        };
        assert_eq!(
            why,
            "The owner signs off: repository github.com/example/widgets keeps sign-offs with \
             the owner."
        );
        agent.answer_approval(request.id, true, "").await.unwrap();
        let answer = pending.await.unwrap();
        assert!(answer.ok && !answer.evidence.unwrap().delegated);
        let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
        assert_eq!(audit.len(), 1, "only the flow's own entry: {audit:?}");
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn only_the_release_runs_signoff_approves_and_audits_the_signed_bump() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let (repo, base) = releasing(&profile, home.path()).await;
        let agent = boss_with(WORKER).await;
        let plan = Plan::parse("bump @worker:app Bump\nok after bump approve @me Check").unwrap();
        let mut ctx = RunContext {
            owner_profile: Some(profile.clone()),
            run_id: Some("release".into()),
            ..Default::default()
        };
        let review = |ctx: &RunContext| {
            delegated_review(
                &plan,
                &plan.steps[1],
                &ancestors(&plan, "ok"),
                ctx,
                &[],
                &Default::default(),
            )
            .unwrap()
        };
        assert!(review(&ctx).release_bump.is_none());
        ctx.release_bump = Some(ReleaseBump {
            signoff: "notes".into(),
            ..bump()
        });
        assert!(review(&ctx).release_bump.is_none());
        ctx.release_bump = Some(bump());
        let ask = ApprovalAsk {
            text: "Approve the version?".into(),
            ..Default::default()
        };
        let steps = |state| -> ApprovalSteps { vec![("bump".into(), state)].into() };
        let task = agent.new_task_id();
        let answer = tokio::time::timeout(
            Duration::from_secs(30),
            agent.ask_approval(
                None,
                task,
                &ask,
                false,
                Some(steps(signed(agent.id(), &base, PATCH))),
                Some(review(&ctx)),
                None,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(answer.ok);
        let proof = answer.evidence.unwrap();
        proof.verify(&agent.id(), &answer.output).unwrap();
        assert!(proof.delegated && proof.model.is_none() && proof.approved == Some(true));
        assert_eq!(proof.prompt_sha256, sha256_hex(ask.text.as_bytes()));
        assert!(answer.output.contains(&sha256_hex(PATCH.as_bytes())));
        let entries = AuditLog::read(&profile.audit_path(), 10).unwrap();
        let entries = &entries[1..]; // The first entry enabled the flow.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].task_id, task);
        assert_eq!(entries[0].outcome, Outcome::Done);
        let note = entries[0].approval_note.as_deref().unwrap();
        assert!(note.contains("1.2.3") && note.contains("1.2.4"));

        // Even with ordinary delegation on, a refusal waits for the owner, not a model.
        profile.set_delegate_signoffs(true).unwrap();
        let mut tampered = signed(agent.id(), &base, "different");
        if let StepState::Done { patch, .. } = &mut tampered {
            *patch = Some(PATCH.into());
        }
        let wrong = PATCH.replacen("widget", "other", 1);
        let extra = PATCH.replace(" edition", "-edition = \"2021\"\n+edition");
        for (state, repo, why) in [
            (
                signed(agent.id(), &base, &extra),
                "example/widgets",
                "version",
            ),
            (
                signed(agent.id(), &base, &wrong),
                "example/widgets",
                "package",
            ),
            (tampered, "example/widgets", "signed"),
            (
                signed(agent.id(), &base, PATCH),
                "example/another",
                "repository",
            ),
        ] {
            ctx.release_bump.as_mut().unwrap().repository = RepoRef::parse(repo).unwrap();
            let task = agent.new_task_id();
            let pending = agent.ask_approval(
                None,
                task,
                &ask,
                false,
                Some(steps(state)),
                Some(review(&ctx)),
                None,
            );
            tokio::pin!(pending);
            assert!(futures_util::poll!(&mut pending).is_pending());
            let request = agent.approvals().pop().unwrap();
            let reason = request.delegation_error.unwrap();
            assert!(reason.contains(why), "{reason}");
            agent
                .answer_approval(request.id, false, "Stop")
                .await
                .unwrap();
            assert!(!pending.await.unwrap().ok);
            let entries = AuditLog::read(&profile.audit_path(), 10).unwrap();
            let refused = entries.last().unwrap();
            assert_eq!(refused.task_id, task);
            assert_eq!(refused.outcome, Outcome::Refused);
            assert!(refused.approval_note.as_deref().unwrap().contains(why));
        }
        assert_eq!(AuditLog::read(&profile.audit_path(), 10).unwrap().len(), 6);
        enable(&profile, &repo, false);
        assert!(
            bump()
                .check(&agent, &steps(signed(agent.id(), &base, PATCH)), &profile)
                .await
                .unwrap_err()
                .to_string()
                .contains("off")
        );
    }

    /// #4742: a write is asked about by the folder's own link here and by where it goes, so
    /// neither a folder's name nor what its peer says it is gets around a refusal.
    #[tokio::test]
    async fn a_bump_is_permitted_only_where_both_its_folder_and_its_target_are() {
        let (_root, profile, repo) = protected_bump().await;
        let own = Some((repo.host.as_str(), repo.slug.as_str()));
        let other = Some(("github.com", "example/alias"));
        let ask = |folder, target| permitted(&profile, folder, target);
        for (folder, target) in [(Some("app"), None), (None, own), (Some("app"), own)] {
            ask(folder, target).unwrap();
        }
        let why = ask(None, None).unwrap_err().to_string();
        assert!(why.contains("isn't known"), "{why}");
        for target in [None, own, other] {
            let why = ask(Some("elsewhere"), target).unwrap_err().to_string();
            assert!(why.contains("no linked repository 'elsewhere'"), "{why}");
        }
        turn_off(&profile, &repo);
        for (folder, target) in [(Some("app"), None), (Some("app"), other), (None, own)] {
            let why = ask(folder, target).unwrap_err().to_string();
            assert!(why.contains("mcbelton/proofkin are protected"), "{why}");
        }
        ask(None, other).unwrap();
    }

    /// #4742: whatever repository its peer says the folder is, a release's bump opens its pull
    /// request only from the boss's own run, and only while the release is allowed.
    #[tokio::test]
    async fn a_release_run_opens_its_bump_only_with_the_owners_profile_and_permission() {
        let (_root, profile, repo) = protected_bump().await;
        let text = "bump @worker:app Bump\nship after bump pr @worker:app Ship";
        let plan = Plan::parse(text).unwrap();
        let ship = &plan.steps[1];
        let peers = [Some(repo.slug.as_str()), Some("example/alias"), None].map(|slug| {
            let mut peer = any_peer("worker", vec![Provider::Copilot], &["app"]);
            peer.shares[0].repo = slug.map(Into::into);
            peer
        });
        let mut ctx = RunContext {
            release: true,
            ..Default::default()
        };
        let refused = |ctx: &RunContext, expected: &str| {
            for peer in &peers {
                let why = may_open(ctx, ship, peer).unwrap_err().to_string();
                assert!(why.contains(expected), "{why}");
            }
        };
        let opens = |ctx: &RunContext| {
            for peer in &peers {
                may_open(ctx, ship, peer).unwrap();
            }
        };
        refused(&ctx, "only the boss's own run");
        ctx.owner_profile = Some(profile.clone());
        opens(&ctx);
        turn_off(&profile, &repo);
        refused(&ctx, "mcbelton/proofkin are protected");
        ctx.release = false;
        opens(&ctx);
    }
}
