//! Verification after a model step, and checks run on demand (#1038). For the latter,
//! a requester asks this worker to run some of a shared
//! folder's checks now, with no model, on the folder as it is or on a branch (a pull
//! request's). The output goes to the requester as it comes, in progress messages; the
//! result is signed evidence like a step's checks, with what an `e2e` check's Playwright
//! tests found (see [`crate::e2e`]). Each check waits for a check slot as any other does.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use tokio::sync::mpsc;

use super::{Event, Inner, Served, TaskRun};
use crate::checks_mcp::{TaskRuns, ToolCheck};
use crate::evidence::{
    CHECK_TIMEOUT, CheckOptions, CheckProgress, CheckResult, Evidence, EvidenceKind,
    run_built_in_reporting, run_check_live, sha256_hex,
};
use crate::llm::LlmTask;
use crate::plan::on_heap;
use crate::protocol::{Origin, Phase, Progress};
use crate::shares::Share;
use crate::worktree::Worktree;

/// How often the output that came is sent on.
const OUTPUT_EVERY: Duration = Duration::from_millis(400);
/// Most output one progress message carries: the rest of a burst is left out.
const MAX_CHUNK: usize = 32 * 1024;

/// A step can use only its own tool's records. Look again immediately before each
/// check, since even another check (notably deps) may have changed the workspace.
pub(super) struct StepChecks<'a> {
    pub(super) runs: Option<&'a TaskRuns>,
    pub(super) dir: &'a Path,
    pub(super) timeout: Duration,
    /// The commit the step started from, if known.
    pub(super) start: Option<&'a str>,
    /// Where a command's output also goes as it comes.
    pub(super) live: Option<mpsc::UnboundedSender<String>>,
}

impl StepChecks<'_> {
    pub(super) async fn command(
        &self,
        name: &str,
        command: &str,
        report: impl FnMut(CheckProgress),
    ) -> CheckResult {
        if let Some(runs) = self.runs
            && self.timeout == crate::checks_mcp::RUN_TIMEOUT
            && let Some(result) = runs
                .reuse(self.dir, ToolCheck::Command(name, command, self.start))
                .await
        {
            return result;
        }
        let options = CheckOptions {
            env: crate::e2e::step_environment(command, self.start),
            live: self.live.clone(),
            ..CheckOptions::default()
        };
        run_check_live(name, command, self.dir, self.timeout, &options, report).await
    }

    pub(super) async fn changed(
        &self,
        start: Option<crate::changed_tests::Start<'_>>,
        ci: bool,
        report: impl FnMut(CheckProgress),
    ) -> CheckResult {
        if let (Some(runs), Some(base)) = (self.runs, &start)
            && self.timeout == crate::checks_mcp::RUN_TIMEOUT
            && let Some(result) = runs.reuse(self.dir, ToolCheck::Changed(base, ci)).await
        {
            return result;
        }
        on_heap(|| crate::changed_tests::run(self.dir, start, ci, self.timeout, &[], report)).await
    }
}

impl Inner {
    /// A timeout can be down to load either when the checks started or when they stopped.
    /// Other machine stops still count towards the usual retry limit.
    pub(super) fn check_load(
        &self,
        stopped: &CheckResult,
        started_loaded: Option<String>,
    ) -> Option<String> {
        if stopped.timed_out() {
            self.machine_busy().or(started_loaded)
        } else {
            None
        }
    }

    /// Runs the checks of `task` (a [`LlmTask::check_run`]) from peer `id` in its folder.
    pub(super) async fn run_checks_on_demand(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        if task.checks.is_empty() {
            bail!("no checks to run");
        }
        if task.checks.iter().any(|c| c == crate::spec::DEPS) {
            bail!(
                "{} runs '{}' only in a model's step: it updates the folder's Cargo.lock",
                self.name,
                crate::spec::DEPS
            );
        }
        if task.checks.iter().any(|c| c == crate::spec::CHANGED) {
            bail!(
                "{} runs '{}' only in a model's step: it runs the tests the step's change adds \
                 or edits",
                self.name,
                crate::spec::CHANGED
            );
        }
        if task.checks.iter().any(|c| c == crate::spec::HOOKS) {
            bail!(
                "{} runs '{}' only in a model's step: it runs the repository's commit hooks on \
                 the step's change",
                self.name,
                crate::spec::HOOKS
            );
        }
        if task.patch.is_some()
            || task.fan_in.is_some()
            || task.taken_up.is_some()
            || task.team.is_some()
            || task.pull_request.is_some()
            || task.lead.is_some()
        {
            bail!("a check run carries no work of its own");
        }
        let (ctx, share) = self.admit_task(id, task, run)?;
        let repo = self.repo_now(&share);
        run.granted = Some(ctx.access);
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: false,
        });
        let branch = task.check_run.as_ref().and_then(|r| r.branch.as_deref());
        let root = self.worktrees_dir.join(&share.name);
        // On a branch, a clean checkout of its commit; else the folder as it is (a linked
        // repository's clone brought up to its latest commit first).
        let (worktree, dir, mut header, on_branch) = match branch {
            Some(branch) => {
                let (commit, note) = self
                    .branch_commit(id, task_id, &share, &root, branch)
                    .await?;
                let (_, prefix) = Worktree::check_base(&share.path).await?;
                let wt = Worktree::for_check(&share.path, &root, &commit).await?;
                let dir = wt.path.join(prefix);
                let short: String = commit.chars().take(12).collect();
                let mut header = format!("Ran on branch `{branch}` at commit `{short}`.");
                if let Some(note) = note {
                    header += &format!(" {note}");
                }
                (Some(wt), dir, header, Some(branch))
            }
            None => {
                let kept = self.update_folder(id, task_id, &share, false).await;
                let commit = Worktree::check_base(&share.path)
                    .await
                    .ok()
                    .map(|(commit, _)| commit.chars().take(12).collect::<String>());
                let mut header = match commit {
                    Some(commit) => format!(
                        "Ran in folder '{}' on its default branch, at commit `{commit}`.",
                        share.name
                    ),
                    None => format!("Ran in folder '{}' as it is.", share.name),
                };
                if let Some(kept) = kept {
                    header += &format!("\n\n{kept}");
                }
                (None, share.path.clone(), header, None)
            }
        };
        // Where a perf check's runs are kept, by branch: the one asked for, else the folder's.
        let place = match task.checks.iter().any(|c| c == crate::perf::CHECK) {
            true => {
                let store = root.join(crate::perf::STORE_DIR);
                crate::perf::Place::of(store, Some(&share.path), &dir, on_branch).await
            }
            false => None,
        };
        let workspace = match &worktree {
            Some(wt) => self.workspaces.worktree(&wt.path, &run.leftovers),
            None => self.workspaces.folder(&dir, &run.leftovers),
        };
        let mut results = Vec::new();
        let mut reports = Vec::new();
        let mut perf = Vec::new();
        let count = task.checks.len();
        // A perf check runs before the analysis of what it measured.
        let analysis = |name: &&String| name.as_str() == crate::perf::ANALYSIS;
        let ordered: Vec<&String> = (task.checks.iter().filter(|c| !analysis(c)))
            .chain(task.checks.iter().filter(analysis))
            .collect();
        for (i, name) in ordered.into_iter().enumerate() {
            let mut text = match count {
                1 => format!("running check {name}"),
                n => format!("running check {name} ({} of {n})", i + 1),
            };
            if !results.is_empty() {
                let earlier: Vec<String> = results
                    .iter()
                    .map(|r: &crate::evidence::CheckResult| {
                        format!("{} {}", r.name, if r.passed { "passed" } else { "failed" })
                    })
                    .collect();
                text += &format!("; {}", earlier.join(", "));
            }
            let (mut result, report) = self
                .run_one_check(id, task_id, &share, name, &dir, &text, place.as_ref())
                .await;
            match report {
                Found::E2e(report) => reports.push(report),
                Found::Perf(report) => perf.push(*report),
                Found::Nothing if name.as_str() == crate::perf::ANALYSIS => {
                    crate::perf::verify_analysis(&mut result, &dir, &mut perf);
                }
                Found::Nothing => {}
            }
            result.output = crate::redact::redact(&result.output).0;
            results.push(result);
        }
        // The cleanup guard goes before the worktree.
        drop(workspace);
        drop(worktree);
        let ok = results.iter().all(|r| r.passed);
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        evidence.share = Some(share.name.clone());
        evidence.repo = repo;
        evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
        evidence.checks = results;
        evidence.e2e = reports;
        evidence.perf = perf;
        header = crate::redact::redact_with_note(&header, &self.name);
        let output = format!("{header}\n\n---\n{}", evidence.summary());
        let evidence = evidence.sign(&output, self.endpoint.secret_key());
        Ok(Served {
            ok,
            output,
            evidence,
            patch: None,
            stopped: None,
            model: None,
            fallback: None,
            failed_sign_ins: None,
            usage: None,
            timing: Vec::new(),
            answer: None,
        })
    }

    /// The commit `branch` of `share`'s repository is on: fetched from its pull request's
    /// repository when the folder is a linked clone, else the branch as the folder has it
    /// (with a note saying so when the fetch failed).
    async fn branch_commit(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        root: &Path,
        branch: &str,
    ) -> Result<(String, Option<String>)> {
        if !crate::worktree::branch_name_ok(branch) {
            bail!("'{branch}' isn't a branch name");
        }
        let mut note = None;
        if let Some(pulls) = &self.pulls {
            self.send_progress(
                id,
                task_id,
                Progress::new(Phase::Running, format!("fetching branch {branch}")),
            );
            match self
                .fetch_pull_branch(pulls.as_ref(), id, share, branch)
                .await
            {
                Ok(fetched) => return Ok((fetched.commit, None)),
                Err(e) => {
                    let why = crate::runs::one_line(&crate::redact::redact(&format!("{e:#}")).0);
                    note = Some(format!(
                        "Note: it couldn't be fetched ({why}); this is the branch as the folder has it."
                    ));
                }
            }
        }
        let commit = Worktree::branch_commit(&share.path, root, branch)
            .await
            .map_err(|e| anyhow!("folder '{}' on {}: {e:#}", share.name, self.name))?;
        Ok((commit, note))
    }

    /// Runs check `name` of `share` in `dir`, sending its output on as it comes. A perf check's
    /// run is kept at `place`, and compared with the baseline there.
    #[allow(clippy::too_many_arguments)]
    async fn run_one_check(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        name: &str,
        dir: &Path,
        text: &str,
        place: Option<&crate::perf::Place>,
    ) -> (crate::evidence::CheckResult, Found) {
        let progress = |text: String, output: Option<String>| {
            self.send_progress(
                id,
                task_id,
                Progress {
                    output,
                    ..Progress::new(Phase::Checking, text)
                },
            );
        };
        let report = |state| {
            let text = match state {
                CheckProgress::Waiting(n) => crate::check_slots::waiting_text(n),
                CheckProgress::Held(why) => why,
                CheckProgress::Starting => text.to_owned(),
                CheckProgress::CargoLock(changes) => changes,
            };
            progress(text, None);
        };
        let Some(command) = share.checks.get(name) else {
            // A read-only built-in check: its report comes with its result.
            return (
                run_built_in_reporting(name, dir, CHECK_TIMEOUT, report).await,
                Found::Nothing,
            );
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let check = async {
            if name == crate::perf::CHECK {
                let slots = crate::check_slots::CheckSlots::for_user();
                let (result, measured) = crate::perf::run(
                    slots.as_ref(),
                    name,
                    command,
                    dir,
                    CHECK_TIMEOUT,
                    Some(tx),
                    place,
                    report,
                )
                .await;
                return (result, Found::Perf(Box::new(measured)));
            }
            let (result, found) =
                crate::e2e::run(name, command, dir, CHECK_TIMEOUT, Some(tx), report).await;
            (result, found.map_or(Found::Nothing, Found::E2e))
        };
        tokio::pin!(check);
        let mut pending = String::new();
        let mut tick = tokio::time::interval(OUTPUT_EVERY);
        let flush = |pending: &mut String| {
            if pending.is_empty() {
                return;
            }
            let mut chunk = std::mem::take(pending);
            if chunk.len() > MAX_CHUNK {
                let mut cut = chunk.len() - MAX_CHUNK;
                while !chunk.is_char_boundary(cut) {
                    cut += 1;
                }
                chunk = format!("…\n{}", &chunk[cut..]);
            }
            progress(text.to_owned(), Some(crate::redact::redact(&chunk).0));
        };
        let done = loop {
            tokio::select! {
                done = &mut check => break done,
                Some(chunk) = rx.recv() => pending.push_str(&chunk),
                _ = tick.tick() => flush(&mut pending),
            }
        };
        while let Ok(chunk) = rx.try_recv() {
            pending.push_str(&chunk);
        }
        flush(&mut pending);
        done
    }
}

/// What a check run on demand found besides its result.
enum Found {
    Nothing,
    E2e(crate::e2e::E2eReport),
    Perf(Box<crate::perf::PerfReport>),
}
