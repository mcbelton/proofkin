//! The work of earlier runs: a step's start from an earlier run's commit (`base=`), and what a
//! finished run's work can open a pull request from.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use serde::Serialize;

use super::pull_requests::{applies, chain_ends, pr_sources, reviewers_for};
use super::{Plan, Recipients, Step, StepState, ancestors};

/// The patch of the work `base=RUN:STEP` names, as evidence run RUN in `runs_dir` keeps
/// it: the commit step STEP made, whose signed record (and the patch's hash in it) must
/// check out.
pub fn base_patch(runs_dir: &Path, base: &str) -> Result<String> {
    let (run_id, step) = base
        .split_once(':')
        .context("base= names an evidence run and its step: RUN:STEP")?;
    let run = crate::runs::RunRecord::load(runs_dir, run_id)
        .with_context(|| format!("there is no evidence run {run_id} in this profile"))?;
    let (run, checks) = run.reverified(Some(&runs_dir.join(&run.id)));
    let record = run
        .steps
        .iter()
        .find(|s| s.step.id == step)
        .with_context(|| format!("evidence run {run_id} has no step {step}"))?;
    match &record.state {
        StepState::Done {
            verified: true,
            evidence: Some(e),
            ..
        } if e.git.as_ref().is_some_and(|g| g.commit.is_some()) => {}
        StepState::Done {
            verified: false, ..
        } => {
            let why = checks
                .into_iter()
                .find(|(id, _)| id == step)
                .and_then(|(_, r)| r.err())
                .map(|e| format!(": {e:#}"))
                .unwrap_or_default();
            bail!("the record of step {step} of evidence run {run_id} doesn't check out{why}");
        }
        _ => bail!(
            "step {step} of evidence run {run_id} has no commit to start from (it changed no files, failed, or its folder isn't shared with --worktrees)"
        ),
    }
    std::fs::read_to_string(runs_dir.join(run_id).join(format!("{step}.patch")))
        .with_context(|| format!("evidence run {run_id} kept no patch of step {step}"))
}

/// What the boss kept of the work `base=RUN:STEP` names, as evidence run RUN in `runs_dir` keeps
/// its steps: its patch ([`base_patch`]), and the files of `.proofkin/` that patch may change,
/// those that step STEP and the chain of earlier work it holds changed and named, the earlier
/// runs it started from too ([`super::fan_in::may_change`], #2795, #2899). What each of the
/// run's steps changed is its patch as the run keeps it, whose hash its signed record checks.
pub(super) fn base_work(runs_dir: &Path, base: &str) -> Result<super::fan_in::EarlierWork> {
    base_work_after(runs_dir, base, &[])
}

/// [`base_work`], from the earlier work `on` names (`RUN:STEP`, each starting from the
/// next): a chain of records that comes back to one of them fails, as it never ends.
fn base_work_after(runs_dir: &Path, base: &str, on: &[&str]) -> Result<super::fan_in::EarlierWork> {
    let (run_id, step) = base
        .split_once(':')
        .context("base= names an evidence run and its step: RUN:STEP")?;
    if on.contains(&base) {
        bail!("base={base} starts from work that starts from it");
    }
    let run = crate::runs::RunRecord::load(runs_dir, run_id)
        .with_context(|| format!("there is no evidence run {run_id} in this profile"))?;
    let plan = plan_of(&run);
    if !plan.steps.iter().any(|s| s.id == step) {
        bail!("evidence run {run_id} has no step {step}");
    }
    let (checked, _) = run.reverified(Some(&runs_dir.join(&run.id)));
    let mut on = on.to_vec();
    on.push(base);
    let patch = |id: &str| kept_patch(runs_dir, &checked, id);
    let earlier = |base: &str| base_work_after(runs_dir, base, &on);
    let recorded = super::fan_in::Recorded {
        patch: &patch,
        base: &earlier,
    };
    let may_change = super::fan_in::may_change(&plan, step, &recorded)?;
    Ok(super::fan_in::EarlierWork {
        may_change: may_change.into_iter().collect(),
        patch: base_patch(runs_dir, base)?,
    })
}

/// The agents that did the work `base=RUN:STEP` names, as evidence run RUN in `runs_dir` keeps
/// it: that of step STEP, of the steps before it, and of the earlier work those start from. Each
/// by its name then, and by its endpoint ID where its signed record checks out.
pub(super) fn base_makers(
    runs_dir: &Path,
    base: &str,
) -> Result<Vec<(String, Option<EndpointId>)>> {
    let (mut makers, mut seen) = (Vec::new(), HashSet::new());
    let mut left = vec![base.to_owned()];
    while let Some(base) = left.pop() {
        if !seen.insert(base.clone()) {
            continue;
        }
        let (run_id, step) = base
            .split_once(':')
            .context("base= names an evidence run and its step: RUN:STEP")?;
        let run = crate::runs::RunRecord::load(runs_dir, run_id)
            .with_context(|| format!("there is no evidence run {run_id} in this profile"))?;
        let (run, _) = run.reverified(Some(&runs_dir.join(&run.id)));
        let mut held = ancestors(&plan_of(&run), step);
        held.insert(step.to_owned());
        for record in run.steps.iter().filter(|s| held.contains(&s.step.id)) {
            makers.extend(maker(&record.state));
            left.extend(record.step.base.clone());
        }
    }
    Ok(makers)
}

/// The agent that did a step in state `state`, once it is done: its name, and its endpoint ID
/// where its signed record checks out.
pub(super) fn maker(state: &StepState) -> Option<(String, Option<EndpointId>)> {
    let StepState::Done {
        peer,
        evidence,
        verified,
        ..
    } = state
    else {
        return None;
    };
    let signed = evidence.as_ref().filter(|_| *verified);
    let id = signed.and_then(|e| e.signer_id.parse().ok());
    Some((peer.clone(), id))
}

/// The patch of the commit step `id` of `run` (checked again, [`RunRecord::reverified`]) made,
/// as the run keeps it; none if its record says it made none and the run kept no patch of it.
/// An error, so that the work that holds it may change nothing in `.proofkin/`, when the run
/// has no record of it or the record doesn't check out, or the run kept no patch of the commit
/// its signed record names, or kept one no signed record names.
///
/// [`RunRecord::reverified`]: crate::runs::RunRecord::reverified
fn kept_patch(runs_dir: &Path, run: &crate::runs::RunRecord, id: &str) -> Result<Option<String>> {
    let path = runs_dir.join(&run.id).join(format!("{id}.patch"));
    let record = (run.steps.iter())
        .find(|s| s.step.id == id)
        .with_context(|| format!("evidence run {} has no record of step {id}", run.id))?;
    match &record.state {
        StepState::Done {
            verified: true,
            evidence: Some(e),
            ..
        } if e.git.as_ref().is_some_and(|g| g.commit.is_some()) => {
            let patch = std::fs::read_to_string(&path);
            patch
                .map(Some)
                .with_context(|| format!("reading {}", path.display()))
        }
        StepState::Done { evidence, .. }
            if !evidence
                .as_ref()
                .is_some_and(|e| e.git.as_ref().is_some_and(|g| g.commit.is_some()))
                && !path.exists() =>
        {
            Ok(None)
        }
        StepState::Done { .. } => bail!(
            "the record of step {id} of evidence run {} doesn't check out",
            run.id
        ),
        _ => bail!("step {id} of evidence run {} isn't done", run.id),
    }
}

/// Work of a finished run that a pull request can be opened from, as [`run_work`] finds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunWork {
    /// The step whose branch has the work: no other step of the run builds on it.
    pub step: String,
    /// The peer that holds the clone, by its name on the allowlist, and the folder.
    pub peer: String,
    pub folder: String,
    pub branch: String,
    pub commit: String,
    /// The pull request's title unless you give one: that of the step that started the work.
    pub title: String,
}

/// The run's steps as a plan, to follow their `after` and `apply=` links.
fn plan_of(run: &crate::runs::RunRecord) -> Plan {
    Plan {
        claims: Vec::new(),
        steps: run.steps.iter().map(|s| s.step.clone()).collect(),
        tracker: None,
        track: None,
        project: None,
        retro_off: false,
        delegate_off: false,
        resume_off: false,
        model: None,
        effort: None,
        context_window: None,
        kind: None,
        about: None,
        checks: None,
        waits: Vec::new(),
        wait_off: false,
        supersedes: Vec::new(),
        priority: None,
    }
}

/// The steps of `run` whose work its pull request steps `prs` ship: those steps, their sources
/// (see [`pr_sources`]), and the steps whose work a source starts from, in any folder.
pub(crate) fn shipped_by(run: &crate::runs::RunRecord, prs: &BTreeSet<&str>) -> BTreeSet<String> {
    let plan = plan_of(run);
    let sources: Vec<&Step> = plan
        .steps
        .iter()
        .filter(|s| prs.contains(s.id.as_str()))
        .flat_map(|pr| pr_sources(&plan, pr))
        .collect();
    plan.steps
        .iter()
        .filter(|s| {
            prs.contains(s.id.as_str())
                || sources
                    .iter()
                    .any(|source| source.id == s.id || applies(&plan, source, &s.id))
        })
        .map(|s| s.id.clone())
        .collect()
}

/// The work of finished run `run` a pull request can be opened from: each signed commit a
/// model's step made in a peer's folder that no other step of the run builds on (through
/// `apply=`), unless a pull request step of the run saw it merged.
pub fn run_work(run: &crate::runs::RunRecord) -> Vec<RunWork> {
    let plan = plan_of(run);
    let made: Vec<(&Step, &str, &str, &crate::evidence::GitCommit)> = run
        .steps
        .iter()
        .filter(|r| !r.step.pr && !r.step.approve && r.step.team.is_none())
        .filter_map(|r| match &r.state {
            StepState::Done {
                peer,
                evidence: Some(e),
                verified: true,
                ..
            } => {
                let git = e.git.as_ref().filter(|g| g.commit.is_some())?;
                Some((&r.step, peer.as_str(), e.share.as_deref()?, git))
            }
            _ => None,
        })
        .collect();
    let steps: Vec<&Step> = made.iter().map(|m| m.0).collect();
    let ends = chain_ends(&plan, &steps);
    let merged: HashSet<String> = run
        .steps
        .iter()
        .filter(|r| r.step.pr && matches!(r.state, StepState::Done { .. }))
        .flat_map(|r| pr_sources(&plan, &r.step))
        .map(|s| s.id.clone())
        .collect();
    made.into_iter()
        .filter(|(step, ..)| ends.iter().any(|e| e.id == step.id) && !merged.contains(&step.id))
        .map(|(step, peer, folder, git)| {
            let first = std::iter::successors(Some(step), |s| {
                s.apply
                    .first()
                    .and_then(|a| plan.steps.iter().find(|x| &x.id == a))
            })
            .take(plan.steps.len())
            .last()
            .unwrap_or(step);
            RunWork {
                step: step.id.clone(),
                peer: peer.to_owned(),
                folder: folder.to_owned(),
                branch: git.branch.clone(),
                commit: git.commit.clone().unwrap_or_default(),
                title: crate::llm::title_of(first.own_text()),
            }
        })
        .collect()
}

/// What to ask the agent that holds the clone, to open a pull request with the work of
/// step `step` of finished run `run` (see [`run_work`]): its branch and commit, titled
/// `title` (else as the work), with the run's sign-offs that came after any of that work,
/// asking `reviewers` (as `reviewers=` names them; else those who signed off) to review it.
pub fn run_pull_request(
    run: &crate::runs::RunRecord,
    step: &str,
    title: Option<&str>,
    reviewers: Option<&[String]>,
    own: &EndpointId,
    recipients: &Recipients,
) -> Result<(RunWork, crate::pulls::PullRequestAsk)> {
    let work = run_work(run)
        .into_iter()
        .find(|w| w.step == step)
        .with_context(|| {
            format!(
                "step {step} of run {} has no work to open a pull request with: it committed nothing in a peer's folder, another step builds on its work, or a pull request step of the run merged it",
                run.id
            )
        })?;
    let plan = plan_of(run);
    // Its work: the step and those whose work it starts from (each a fan-in applies, #2309).
    let mut chain: HashSet<&str> = HashSet::new();
    let mut todo: Vec<&str> = vec![step];
    while let Some(id) = todo.pop() {
        let Some(s) = plan.steps.iter().find(|s| s.id == id) else {
            continue;
        };
        if chain.insert(s.id.as_str()) {
            todo.extend(s.apply.iter().map(String::as_str));
        }
    }
    let signoffs: Vec<crate::pulls::SignOff> = run
        .steps
        .iter()
        .filter(|r| r.step.approve)
        .filter(|r| {
            let before = ancestors(&plan, &r.step.id);
            chain.iter().any(|c| before.contains(*c))
        })
        .filter_map(|r| match &r.state {
            StepState::Done {
                output,
                evidence: Some(evidence),
                verified: true,
                ..
            } if evidence.kind == crate::evidence::EvidenceKind::Approval
                && evidence.approved == Some(true) =>
            {
                Some(crate::pulls::SignOff {
                    step: r.step.id.clone(),
                    output: output.clone(),
                    evidence: evidence.clone(),
                })
            }
            _ => None,
        })
        .collect();
    let title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(crate::llm::title_of)
        .unwrap_or_else(|| work.title.clone());
    let reviewers = reviewers_for(reviewers, &signoffs, own, recipients);
    let ask = crate::pulls::PullRequestAsk {
        branch: work.branch.clone(),
        commit: work.commit.clone(),
        title,
        signoffs,
        reviewers,
        // A request from a finished run is not a PR step of its plan.
        update_off: true,
        comments_off: true,
        ci_off: true,
        ci_cancel_off: true,
        draft: false,
        labels: Vec::new(),
        retry_profile: None,
        takeover: None,
        boss_merges: false,
        people: crate::pulls::approvals::PeopleAsk::Now,
        requester_github: recipients.github.clone(),
        copilot_review: false,
        work_item: None,
        supersedes: Vec::new(),
        lessons: None,
        description: None,
    };
    Ok((work, ask))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Evidence;
    use crate::llm::Access;
    use crate::trust::{GithubAccount, TrustStore};
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn a_step_starts_from_an_earlier_runs_work_as_its_record_has_it() {
        let plan = Plan::parse("a @bob:app base=run-1:impl do").unwrap();
        assert_eq!(plan.steps[0].base.as_deref(), Some("run-1:impl"));
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        for (text, why) in [
            (
                "a @bob:app base=nope do",
                "base= needs an evidence run and its step",
            ),
            ("a @bob base=r:s do", "has base=, so it needs a folder"),
            (
                "a @bob:app do\nb after a @bob:app apply=a base=r:s do",
                "base= (another run's) or apply= (this run's), not both",
            ),
            (
                "a @bob:app do\nok after a approve @me base=r:s Fine?",
                "step 'ok' is a person's sign-off",
            ),
            ("x team @bob:app base=r:s do", "step 'x' is a team step"),
            (
                "a @bob:app do\np after a pr @bob:app base=r:s",
                "opens a pull request with the work before it",
            ),
            ("q @workiq base=r:s What changed?", "is answered by Work IQ"),
        ] {
            assert!(err(text).contains(why), "{text}: {}", err(text));
        }

        // The patch comes from the run's signed record, which must check out.
        let (bob, own) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        let patch = "diff --git a/x b/x\n";
        let mut e = Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "bob",
            bob.public(),
            own.public(),
            1,
        );
        e.share = Some("app".into());
        e.git = Some(crate::evidence::GitCommit {
            branch: "p2p/boss/1".into(),
            base: "base".into(),
            commit: Some("c1".into()),
            files: vec!["x".into()],
            patch_sha256: Some(crate::evidence::sha256_hex(patch.as_bytes())),
            merged: None,
            left_out: Vec::new(),
        });
        let states: BTreeMap<String, StepState> = [(
            "impl".to_owned(),
            StepState::Done {
                peer: "bob".into(),
                output: "did it".into(),
                evidence: Some(e.sign("did it", &bob)),
                verified: true,
                patch: Some(patch.into()),
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
            },
        )]
        .into_iter()
        .collect();
        let made = Plan::parse("impl @bob:app do").unwrap();
        let mut run =
            crate::runs::RunRecord::new("boss", &own.public().to_string(), "", &made, &states, 0);
        run.id = "run-1".into();
        let dir = tempfile::tempdir().unwrap();
        run.save(dir.path()).unwrap();
        assert_eq!(base_patch(dir.path(), "run-1:impl").unwrap(), patch);
        for (base, why) in [
            (
                "run-2:impl",
                "there is no evidence run run-2 in this profile",
            ),
            ("run-1:nope", "evidence run run-1 has no step nope"),
        ] {
            assert_eq!(base_patch(dir.path(), base).unwrap_err().to_string(), why);
        }
        std::fs::write(dir.path().join("run-1").join("impl.patch"), "changed\n").unwrap();
        let tampered = format!("{:#}", base_patch(dir.path(), "run-1:impl").unwrap_err());
        assert!(
            tampered.starts_with("the record of step impl of evidence run run-1 doesn't check out"),
            "{tampered}"
        );
    }

    #[test]
    fn a_finished_runs_work_opens_with_the_sign_offs_on_it() {
        use crate::evidence::{EvidenceKind, GitCommit};
        let text = "impl @bob:app Write the parser\n\
                    check after impl @carol:app apply=impl verify=test Check it\n\
                    docs @bob:docs Write the docs\n\
                    ok after check approve @carol Ship it?\n\
                    early after impl approve @me Looks right?\n\
                    late after docs approve @me Docs fine?";
        let plan = Plan::parse(text).unwrap();
        let key = || iroh::SecretKey::generate();
        let (own, bob, carol) = (key(), key(), key());
        let made = |by: &iroh::SecretKey, peer: &str, folder: &str, branch: &str| {
            let mut e = Evidence::new(EvidenceKind::Task, peer, by.public(), own.public(), 1);
            e.share = Some(folder.into());
            e.git = Some(GitCommit {
                branch: branch.into(),
                base: "base".into(),
                commit: Some(format!("{branch}-commit")),
                files: vec!["x".into()],
                patch_sha256: None,
                merged: None,
                left_out: Vec::new(),
            });
            StepState::Done {
                peer: peer.into(),
                output: "did it".into(),
                evidence: Some(e.sign("did it", by)),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
            }
        };
        let approved = |by: &iroh::SecretKey, name: &str| {
            let output = format!("Approved by {name}: fine");
            let mut e = Evidence::new(EvidenceKind::Approval, name, by.public(), own.public(), 2);
            e.approved = Some(true);
            StepState::Done {
                peer: name.into(),
                output: output.clone(),
                evidence: Some(e.sign(&output, by)),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
            }
        };
        let states: BTreeMap<String, StepState> = [
            ("impl", made(&bob, "bob", "app", "p2p/boss/1")),
            ("check", made(&carol, "carol", "app", "p2p/boss/2")),
            ("docs", made(&bob, "bob", "docs", "p2p/boss/3")),
            ("ok", approved(&carol, "carol")),
            ("early", approved(&own, "you")),
            ("late", approved(&own, "you")),
        ]
        .into_iter()
        .map(|(id, s)| (id.to_owned(), s))
        .collect();
        let run =
            crate::runs::RunRecord::new("boss", &own.public().to_string(), text, &plan, &states, 0);
        // check's branch has impl's work too: it, and docs, can be opened.
        let work = run_work(&run);
        assert_eq!(
            work.iter()
                .map(|w| (
                    w.step.as_str(),
                    w.peer.as_str(),
                    w.folder.as_str(),
                    w.title.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                ("check", "carol", "app", "Write the parser"),
                ("docs", "bob", "docs", "Write the docs")
            ]
        );
        assert!(
            run_pull_request(
                &run,
                "impl",
                None,
                None,
                &own.public(),
                &Recipients::default()
            )
            .unwrap_err()
            .to_string()
            .contains("another step builds on its work")
        );
        // It carries the sign-offs on any of its work, and asks those who gave them.
        let mut trust = TrustStore::default();
        trust.allow(crate::trust::TrustedPeer {
            name: "carol".into(),
            id: carol.public(),
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        trust.prove(
            &carol.public(),
            &GithubAccount::parse("carol-gh").unwrap(),
            1,
        );
        let mut recipients = Recipients::new(trust, Vec::new());
        recipients.github = Some("me-gh".into());
        let (w, ask) =
            run_pull_request(&run, "check", Some("  "), None, &own.public(), &recipients).unwrap();
        assert_eq!(
            (w.branch.as_str(), ask.commit.as_str(), ask.title.as_str()),
            ("p2p/boss/2", "p2p/boss/2-commit", "Write the parser")
        );
        let signed: Vec<&str> = ask.signoffs.iter().map(|s| s.step.as_str()).collect();
        assert_eq!(signed, ["ok", "early"]);
        assert_eq!(ask.reviewers, ["carol-gh", "me-gh"]);
        let named = ["octocat".to_owned()];
        let (_, docs) = run_pull_request(
            &run,
            "docs",
            Some("Docs"),
            Some(&named),
            &own.public(),
            &recipients,
        )
        .unwrap();
        assert_eq!(
            (
                docs.title.as_str(),
                docs.signoffs.len(),
                docs.reviewers.as_slice()
            ),
            ("Docs", 1, ["octocat".to_owned()].as_slice())
        );

        // Work a pull request step of the run saw merged is in already.
        let shipped = format!("{text}\nship after ok pr @carol:app");
        let plan = Plan::parse(&shipped).unwrap();
        let mut states = states;
        states.insert(
            "ship".into(),
            StepState::Done {
                peer: "carol".into(),
                output: "Pull request #1 was merged".into(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
            },
        );
        let run = crate::runs::RunRecord::new(
            "boss",
            &own.public().to_string(),
            &shipped,
            &plan,
            &states,
            0,
        );
        let steps: Vec<String> = run_work(&run).into_iter().map(|w| w.step).collect();
        assert_eq!(steps, ["docs"]);
    }

    /// #2795, #2899: the files the work `base=RUN:STEP` may change in `.proofkin/` are found
    /// along its whole chain of earlier runs, however long, each by what its step changed and
    /// named, and a chain that comes back to work it holds fails rather than going round.
    #[test]
    fn base_work_names_the_files_of_its_whole_chain_of_earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (bob, own) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        // Run `id`'s step s, its work `patch` signed by bob.
        let save = |id: &str, text: &str, patch: Option<&str>| {
            let plan = Plan::parse(text).unwrap();
            let states: BTreeMap<String, StepState> = patch
                .map(|patch| {
                    let mut e = Evidence::new(
                        crate::evidence::EvidenceKind::Task,
                        "bob",
                        bob.public(),
                        own.public(),
                        1,
                    );
                    e.share = Some("app".into());
                    e.git = Some(crate::evidence::GitCommit {
                        branch: format!("p2p/boss/{id}"),
                        base: "base".into(),
                        commit: Some("c1".into()),
                        files: Vec::new(),
                        patch_sha256: Some(crate::evidence::sha256_hex(patch.as_bytes())),
                        merged: None,
                        left_out: Vec::new(),
                    });
                    let state = StepState::Done {
                        peer: "bob".into(),
                        output: "did it".into(),
                        evidence: Some(e.sign("did it", &bob)),
                        verified: true,
                        patch: Some(patch.into()),
                        model: None,
                        note: None,
                        pull: None,
                        built_on: None,
                        repo: None,
                    };
                    ("s".to_owned(), state)
                })
                .into_iter()
                .collect();
            let boss = own.public().to_string();
            let mut run = crate::runs::RunRecord::new("boss", &boss, text, &plan, &states, 0);
            run.id = id.into();
            run.save(dir.path()).unwrap();
        };
        let adds = |k: usize| {
            format!(
                "diff --git a/docs/{k}.md b/docs/{k}.md\nnew file mode 100644\n\
                 --- /dev/null\n+++ b/docs/{k}.md\n@@ -0,0 +1 @@\n+{k}\n"
            )
        };
        let mut patch = adds(0);
        save("run-0", "s @bob:app Change docs/0.md.", Some(&patch));
        for k in 1..20 {
            patch += &adds(k);
            let text = format!("s @bob:app base=run-{}:s Change docs/{k}.md.", k - 1);
            save(&format!("run-{k}"), &text, Some(&patch));
        }
        let work = base_work(dir.path(), "run-19:s").unwrap();
        assert_eq!(work.patch, patch);
        let named = work.may_change;
        assert_eq!(named.len(), 20, "{named:?}");
        assert!(named.contains("docs/0.md") && named.contains("docs/19.md"));

        save("loop-a", "s @bob:app base=loop-b:s Change docs/a.md.", None);
        save("loop-b", "s @bob:app base=loop-a:s Change docs/b.md.", None);
        let err = format!("{:#}", base_work(dir.path(), "loop-a:s").err().unwrap());
        assert!(
            err.contains("base=loop-a:s starts from work that starts from it"),
            "{err}"
        );
    }

    /// Review of #2899: in an earlier run, `a` changed `.proofkin/x.md` without naming it and
    /// `b`, which applied a's work, named it. Whether a's patch the run keeps is intact, changed
    /// since its signed record, or gone, b's work may not change x: one the boss can't read back
    /// as signed lets it change nothing, never counting a's change as b's.
    #[test]
    fn earlier_work_whose_chains_patch_is_gone_or_changed_may_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (bob, own) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        let done = |id: &str, patch: &str| {
            let mut e = Evidence::new(
                crate::evidence::EvidenceKind::Task,
                "bob",
                bob.public(),
                own.public(),
                1,
            );
            e.share = Some("app".into());
            e.git = Some(crate::evidence::GitCommit {
                branch: format!("p2p/boss/{id}"),
                base: "base".into(),
                commit: Some(format!("c-{id}")),
                files: Vec::new(),
                patch_sha256: Some(crate::evidence::sha256_hex(patch.as_bytes())),
                merged: None,
                left_out: Vec::new(),
            });
            let state = StepState::Done {
                peer: "bob".into(),
                output: "did it".into(),
                evidence: Some(e.sign("did it", &bob)),
                verified: true,
                patch: Some(patch.into()),
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
            };
            (id.to_owned(), state)
        };
        let adds = |path: &str| {
            format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n\
                 --- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{path}\n"
            )
        };
        let x = ".proofkin/x.md";
        let a = adds(x);
        let b = format!("{a}{}", adds("docs/b.md"));
        let text = "a @bob:app Change README.md.\n\
                    b after a @bob:app apply=a Change .proofkin/x.md. Change docs/b.md.";
        let plan = Plan::parse(text).unwrap();
        let states: BTreeMap<String, StepState> = [done("a", &a), done("b", &b)].into();
        let boss = own.public().to_string();
        let mut run = crate::runs::RunRecord::new("boss", &boss, text, &plan, &states, 0);
        run.id = "run-1".into();
        run.save(dir.path()).unwrap();
        let may_change = || base_work(dir.path(), "run-1:b").unwrap().may_change;
        assert_eq!(may_change(), BTreeSet::from(["docs/b.md".to_owned()]));

        let a_patch = dir.path().join("run-1").join("a.patch");
        std::fs::write(&a_patch, adds("README.md")).unwrap();
        assert!(may_change().is_empty());
        std::fs::remove_file(&a_patch).unwrap();
        assert!(may_change().is_empty());
    }
}
