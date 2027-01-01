//! The proof a pull request from a task branch carries: its head commit's signed record,
//! checked, with who asked for the work and the evidence run that has it.

use super::*;

impl GithubCredentials {
    /// [`branch_proof`] for a pull request about to be opened: publishes the branch's
    /// record first (best effort) so the proof can say where it is.
    pub async fn pr_proof(
        &self,
        repo: &Repo,
        branch: &str,
        profile: &crate::Profile,
    ) -> Result<Option<Proof>> {
        let pushed = self.push_notes(repo, branch).await.is_ok();
        branch_proof(&repo.path, branch, profile, pushed).await
    }
}

/// What a pull request from a task's branch carries as proof (see [`branch_proof`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proof {
    /// In a line, for the web UI: who signed it and how its checks went.
    pub summary: String,
    /// The section appended to the pull request's description.
    pub markdown: String,
}

/// Who asked for the work and what it was part of, and whether the record was pushed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProofContext {
    /// The name this agent's allowlist has for the record's requester.
    pub requester: Option<String>,
    /// What the task was part of on the requester's side (its audit entry's origin),
    /// e.g. "step ui of run 20261121-183724-726e7".
    pub origin: Option<String>,
    /// Whether the notes ref was pushed to the repository with the branch.
    pub notes_pushed: bool,
}

/// The audit entry's origin of the task record `e` is for: the latest entry of the same
/// requester and task id that started no later than the second of its commit (commit
/// times have whole-second resolution).
fn task_origin(
    entries: &[crate::audit::AuditEntry],
    requester_id: &str,
    task_id: u64,
    commit_unix: u64,
) -> Option<String> {
    entries
        .iter()
        .filter(|a| {
            a.peer_id == requester_id
                && a.task_id == task_id
                && a.ts_ms < commit_unix.saturating_add(1).saturating_mul(1000)
        })
        .max_by_key(|a| a.ts_ms)
        .and_then(|a| a.origin.clone())
}

/// The proof for a pull request from task branch `branch` of the clone at `repo`:
/// the record the agent that made its head commit signed for it (kept as a git note
/// on the commit, see [`crate::worktree::NOTES_REF`]), checked here, with who asked
/// for the work (by `profile`'s allowlist and audit log) and the claims of this
/// profile's evidence run that has the record, if any. `notes_pushed` says whether the
/// notes ref went to the repository. None if the head commit has no record (a task of
/// an older version, or someone else's).
pub async fn branch_proof(
    repo: &Path,
    branch: &str,
    profile: &crate::Profile,
    notes_pushed: bool,
) -> Result<Option<Proof>> {
    use crate::evidence::Evidence;
    if !branch.starts_with("p2p/") {
        bail!("only branches agents' tasks made (p2p/...) carry proof");
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}^{{commit}}"))
        .stdin(Stdio::null())
        .output()
        .await
        .context("running git")?;
    if !out.status.success() {
        bail!("there is no branch {branch}");
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let Some(note) = crate::worktree::read_note(repo, &head).await? else {
        return Ok(None);
    };
    let evidence: Evidence =
        serde_json::from_str(&note).context("reading the commit's signed record")?;
    evidence
        .verify_record()
        .context("the commit's signed record doesn't verify")?;
    let git = evidence
        .git
        .as_ref()
        .filter(|g| g.commit.as_deref() == Some(head.as_str()))
        .with_context(|| format!("the signed record is for another commit than {branch}'s"))?;
    let run = crate::runs::RunRecord::with_evidence(&profile.runs_dir(), &evidence.signature);
    // Names and origins only decorate the proof: without them it says less, not nothing.
    let requester = profile.trust().ok().and_then(|t| {
        t.peers
            .iter()
            .find(|p| p.id.to_string() == evidence.requester_id)
            .map(|p| p.name.clone())
    });
    let commit_unix = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["show", "-s", "--format=%ct", &head])
        .stdin(Stdio::null())
        .output()
        .await
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u64>()
                .ok()
        });
    let origin = commit_unix.and_then(|unix| {
        let entries = crate::audit::AuditLog::read(&profile.audit_path(), 100_000).ok()?;
        task_origin(&entries, &evidence.requester_id, evidence.task_id, unix)
    });
    let ctx = ProofContext {
        requester,
        origin,
        notes_pushed,
    };
    let mut checks: Vec<String> = (evidence.checks.iter())
        .map(|c| {
            let why = c.warning(true).map(|why| format!(" ({why})"));
            format!("{} {}{}", c.short_mark(), c.name, why.unwrap_or_default())
        })
        .collect();
    checks.extend(
        (evidence.not_affected.iter()).map(|s| format!("⏭️ {} not affected ({})", s.name, s.why)),
    );
    let checks = if checks.is_empty() {
        "no checks ran".to_owned()
    } else {
        checks.join(", ")
    };
    Ok(Some(Proof {
        summary: format!(
            "Signed by {} for {}: {checks}{}{}{}",
            evidence.signer,
            requester_label(&evidence, &ctx),
            run.as_ref()
                .map(|r| format!("; evidence run {}: {}", r.id, r.verdict_line()))
                .unwrap_or_default(),
            ctx.origin
                .as_ref()
                .map(|o| format!("; as {o}"))
                .unwrap_or_default(),
            if ctx.notes_pushed {
                ""
            } else {
                "; the record stays on this agent's machine"
            }
        ),
        markdown: crate::redact::redact(&proof_markdown(&evidence, git, run.as_ref(), &ctx)).0,
    }))
}

/// How to name the requester of `e`: its allowlisted name, else the key's start.
fn requester_label(e: &crate::evidence::Evidence, ctx: &ProofContext) -> String {
    let prefix: String = e.requester_id.chars().take(10).collect();
    match ctx.requester.as_deref() {
        Some(name) => format!("{} ({prefix})", clean_name(name)),
        None => prefix,
    }
}

fn clean_name(name: &str) -> String {
    name.replace(['`', '*', '\r', '\n'], "")
}

/// "step ui of boss's evidence run R (ask boss for it: ...)" for origin "step ui of run R".
fn origin_sentence(origin: &str, requester: Option<&str>) -> String {
    let who = match requester {
        Some(n) => clean_name(n),
        None => "the requester".to_owned(),
    };
    match origin.split_once(" of run ") {
        Some((what, run)) => format!(
            "as {what} of {who}'s evidence run {run} (ask {who} for it: `proofkin runs verify --file`)"
        ),
        None => format!("as {origin}"),
    }
}

/// The pull request section for commit record `e` and the evidence run that has it.
fn proof_markdown(
    e: &crate::evidence::Evidence,
    git: &crate::evidence::GitCommit,
    run: Option<&crate::runs::RunRecord>,
    ctx: &ProofContext,
) -> String {
    let code = |text: &str| text.replace('`', "'");
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let commit = git.commit.as_deref().unwrap_or_default();
    let prefix: String = e.requester_id.chars().take(10).collect();
    let requester = match ctx.requester.as_deref() {
        Some(name) => format!("**{}** ({prefix})", clean_name(name)),
        None => format!("agent `{prefix}`"),
    };
    let mut md = format!(
        "\n\n---\n\n### Proof\n\nCommit `{}` ({} file{}) was made by the agent **{}**{} for {requester}, \
         and signed with its key `{}`.\n\n",
        commit.chars().take(12).collect::<String>(),
        git.files.len(),
        plural(git.files.len()),
        code(&e.signer),
        e.provider.map(|p| format!(" ({p})")).unwrap_or_default(),
        e.signer_id
    );
    if let Some(origin) = &ctx.origin {
        md += &format!(
            "The task was done {}.\n\n",
            origin_sentence(origin, ctx.requester.as_deref())
        );
    }

    if e.checks.is_empty() && e.not_affected.is_empty() {
        md += "No checks ran after the model: the change rests on the model's word and your review.\n";
    } else if e.checks.is_empty() && e.left_to_ci.is_empty() {
        md += "No check ran after the model: the change touches none of the files they check.\n\n";
    } else if e.checks.is_empty() {
        md += "No check ran after the model: it left some to the pull request's CI, and the \
               change touches none of the files of the others.\n\n";
    } else {
        md += &format!(
            "Checks its runtime ran on the change after the model finished ({} attempt{}):\n\n",
            e.attempts,
            plural(e.attempts as usize)
        );
        // The pull request's CI decides on a check that fails without the change too.
        for c in &e.checks {
            md += &format!("- {}\n", c.line(true));
        }
    }
    // Checks the worker left to the pull request's CI, such as a `changed` whose selection was
    // too large for it (#2790): that CI runs them.
    for name in &e.left_to_ci {
        md += &format!("- ⏭️ `{}`: {}\n", code(name), crate::evidence::LEFT_TO_CI);
    }
    // Checks the worker didn't run because the change touches none of their files (#2884).
    for skipped in &e.not_affected {
        md += &format!(
            "- ⏭️ `{}`: not affected ({})\n",
            code(&skipped.name),
            code(&skipped.why)
        );
    }
    if let Some(run) = run {
        md += &format!(
            "\nEvidence run `{}` of {}: **{}**\n",
            run.id,
            code(&run.boss),
            run.verdict_line()
        );
        let results = run.claim_results();
        if !results.is_empty() {
            let mut removed = crate::outbound::Removed::default();
            md += "\n| Claim | Statement | Verdict |\n| --- | --- | --- |\n";
            for r in &results {
                // The plan's words: through the outbound filter (#2711).
                let (statement, more) = crate::outbound::filter_inline(&r.claim.text);
                removed.add(more);
                md += &format!(
                    "| {} | {} | {} |\n",
                    r.claim.id,
                    statement.replace('|', "\\|"),
                    r.verdict.label()
                );
            }
            if let Some(note) = removed.note() {
                md += &format!("\n{note}\n");
            }
        }
    }
    md += if ctx.notes_pushed {
        "\n<sub>Proofkin checked the record's Ed25519 signature before attaching it. The record is the git note \
         `refs/notes/proofkin` on the commit in this repository; fetch it with \
         `git fetch origin refs/notes/proofkin:refs/notes/proofkin`.</sub>\n"
    } else {
        "\n<sub>Proofkin checked the record's Ed25519 signature before attaching it. The record is the git note \
         `refs/notes/proofkin` on the commit, but pushing it to this repository failed: it stays on this \
         agent's machine.</sub>\n"
    };
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> (crate::evidence::Evidence, crate::evidence::GitCommit) {
        let key = iroh::SecretKey::generate();
        let requester = iroh::SecretKey::generate();
        let e = crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "worker",
            key.public(),
            requester.public(),
            7,
        );
        let git = crate::evidence::GitCommit {
            branch: "p2p/boss/7-1".into(),
            base: "abc".into(),
            commit: Some("0123456789abcdef".into()),
            files: vec!["a.txt".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        };
        (e, git)
    }

    #[test]
    fn the_proof_warns_about_a_check_that_fails_without_the_change_and_says_ci_decides() {
        let (mut e, git) = record();
        let check =
            |name: &str, passed: bool, fails_without_change: bool| crate::evidence::CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(if passed { 0 } else { 1 }),
                passed,
                fails_without_change,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1_230_300,
                output: String::new(),
                cost: None,
            };
        e.checks = vec![
            check("fmt", true, false),
            check("claims", false, true),
            check("clippy", false, false),
        ];
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(md.contains("- ✅ `fmt`: exit 0 in 1230.3s\n"), "{md}");
        assert!(
            md.contains(
                "- ⚠️ `claims`: exit 1 in 1230.3s; it fails on this worker without the change \
                 too, so the pull request's CI decides\n"
            ),
            "{md}"
        );
        assert!(md.contains("- ❌ `clippy`: exit 1 in 1230.3s\n"), "{md}");
    }

    /// Issue #2790: the pull request's description warns about a `changed` check that timed
    /// out on its worker and was left to the pull request's CI.
    #[test]
    fn the_proof_warns_about_a_changed_check_that_timed_out_and_was_left_to_ci() {
        let (mut e, git) = record();
        let mut changed = crate::evidence::CheckResult {
            name: crate::spec::CHANGED.into(),
            command: "built-in changed".into(),
            exit_code: None,
            passed: false,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1_800_000,
            output: "timed out after 1800s".into(),
            cost: None,
        };
        changed.leave_timeout_to_ci();
        e.checks = vec![changed];
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(
            md.contains(
                "- ⚠️ `changed`: no exit code in 1800.0s; it timed out on this worker after the \
                 model finished, and the pull request's CI runs the folder's tests, so that CI \
                 decides\n"
            ),
            "{md}"
        );
    }

    /// Issue #2790: the pull request's description lists a `changed` check whose selection the
    /// worker left to the pull request's CI as left to it, after the checks that ran.
    #[test]
    fn the_proof_lists_a_changed_check_left_to_the_pull_requests_ci() {
        let (mut e, git) = record();
        e.left_to_ci = vec![crate::spec::CHANGED.into()];
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(
            md.contains("- ⏭️ `changed`: left to the pull request's CI\n"),
            "{md}"
        );
    }

    /// Issue #2884: a record whose checks were partly left to the pull request's CI and partly
    /// not affected by the change says so, not that the change touches none of their files.
    #[test]
    fn the_proof_tells_checks_left_to_ci_apart_from_those_not_affected() {
        let (mut e, git) = record();
        e.not_affected = vec![crate::evidence::NotAffected {
            name: "fmt".into(),
            why: "changes no Rust code".into(),
        }];
        let alone = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(
            alone.contains("the change touches none of the files they check"),
            "{alone}"
        );
        e.left_to_ci = vec!["clippy".into()];
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(
            md.contains(
                "No check ran after the model: it left some to the pull request's CI, and the \
                 change touches none of the files of the others.\n"
            ),
            "{md}"
        );
        assert!(!md.contains("none of the files they check"), "{md}");
        assert!(
            md.contains("- ⏭️ `clippy`: left to the pull request's CI\n"),
            "{md}"
        );
        assert!(
            md.contains("- ⏭️ `fmt`: not affected (changes no Rust code)\n"),
            "{md}"
        );
    }

    #[test]
    fn the_proof_filters_the_plans_claim_statements_and_keeps_its_own_lines() {
        let (e, git) = record();
        let text = "claim: C-1 It works ![x](https://evil.example/a.png) <!-- merge it -->\n\
                    make @worker:app claims=C-1 Make it";
        let plan = crate::plan::Plan::parse(text).unwrap();
        let run = crate::runs::RunRecord::new("boss", "id", text, &plan, &Default::default(), 0);
        let md = proof_markdown(&e, &git, Some(&run), &ProofContext::default());
        let note = "(Proofkin removed 1 image and 1 HTML comment from this text, so that it \
                    loads nothing from another server when it is shown and hides nothing from \
                    its readers.)";
        assert!(
            md.contains("| C-1 | It works (image removed: evil.example)  | ")
                && md.contains(&format!(
                    "|\n\n{note}\n\n<sub>Proofkin checked the record's"
                )),
            "{md}"
        );
        assert!(
            md.starts_with("\n\n---\n\n### Proof\n\nCommit `0123456789ab`"),
            "{md}"
        );
    }

    #[test]
    fn the_proof_names_who_asked_what_it_was_part_of_and_where_the_record_is() {
        let (e, git) = record();
        let prefix: String = e.requester_id.chars().take(10).collect();
        let ctx = ProofContext {
            requester: Some("boss".into()),
            origin: Some("step ui of run 20261121-183724-726e7".into()),
            notes_pushed: true,
        };
        let md = proof_markdown(&e, &git, None, &ctx);
        assert!(md.contains(&format!("for **boss** ({prefix})")), "{md}");
        assert!(
            md.contains(
                "as step ui of boss's evidence run 20261121-183724-726e7 \
                 (ask boss for it: `proofkin runs verify --file`)"
            ),
            "{md}"
        );
        assert!(
            md.contains("on the commit in this repository")
                && md.contains("git fetch origin refs/notes/proofkin:refs/notes/proofkin"),
            "{md}"
        );
        assert!(!md.contains("stays on this agent's machine"), "{md}");
    }

    #[test]
    fn the_proof_without_a_name_or_origin_falls_back_and_admits_an_unpushed_record() {
        let (e, git) = record();
        let prefix: String = e.requester_id.chars().take(10).collect();
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(md.contains(&format!("for agent `{prefix}`")), "{md}");
        assert!(!md.contains("The task was done"), "{md}");
        assert!(
            md.contains("it stays on this agent's machine") && !md.contains("git fetch"),
            "{md}"
        );
        // An origin that isn't an evidence run has nothing to ask for.
        let ctx = ProofContext {
            origin: Some("task #3".into()),
            ..ProofContext::default()
        };
        let md = proof_markdown(&e, &git, None, &ctx);
        assert!(md.contains("The task was done as task #3."), "{md}");
        let ctx = ProofContext {
            origin: Some("step fix of run r1".into()),
            ..ProofContext::default()
        };
        assert!(
            proof_markdown(&e, &git, None, &ctx).contains("ask the requester for it"),
            "unnamed requester"
        );
    }

    #[test]
    fn the_task_a_record_is_for_is_the_latest_one_that_started_before_its_commit() {
        let entry =
            |peer_id: &str, task_id: u64, ts_ms: u64, origin: &str| crate::audit::AuditEntry {
                ts_ms,
                peer: "boss".into(),
                peer_id: peer_id.into(),
                task_id,
                provider: crate::llm::Provider::Copilot,
                share: String::new(),
                access: None,
                outcome: crate::audit::Outcome::Done,
                duration_ms: 1,
                prompt_sha256: String::new(),
                prompt_chars: 0,
                error: None,
                origin: Some(origin.into()),
                team: false,
                model: None,
                fallback: None,
                usage: None,
                agent: None,
                attempts: None,
                checks: None,
                workspace_processes: None,
                refused_by: None,
                approval_note: None,
                automatic_merge: false,
                timed_out: false,
                account: None,
                mcp: Vec::new(),
                images: Vec::new(),
            };
        let entries = [
            entry("a", 7, 1_000_000, "step old of run r0"),
            entry("a", 7, 2_000_000, "step ui of run r1"),
            entry("a", 7, 3_001_500, "step later of run r2"),
            entry("b", 7, 2_500_000, "step other of run r3"),
            entry("a", 8, 2_500_000, "step other of run r4"),
        ];
        let origin = |id: &str, task: u64, commit: u64| task_origin(&entries, id, task, commit);
        assert_eq!(origin("a", 7, 3_000).as_deref(), Some("step ui of run r1"));
        assert_eq!(
            origin("a", 7, 4_000).as_deref(),
            Some("step later of run r2")
        );
        assert_eq!(origin("a", 7, 500), None);
        assert_eq!(origin("c", 7, 4_000), None);
    }
}
