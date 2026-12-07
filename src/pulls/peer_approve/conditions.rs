//! The conditions an automatic approval needs, each checked by code on the exact head,
//! and the review bodies that say what code found.

use super::*;

/// A condition every automatic approval needs, checked by code on the exact head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    /// The requester is allowed, and GitHub reports the head the request names.
    Requester = 1,
    /// The required checks passed on the head, with at least one check run.
    Checks = 2,
    /// No review thread that counts is unresolved.
    Threads = 3,
    /// The agent's own review of the head found nothing blocking.
    Review = 4,
    /// No never-approve path is touched, and the change is within the size limit.
    Paths = 5,
    /// The hourly limit isn't reached.
    Hourly = 6,
    /// The request's Proofkin evidence verifies.
    Evidence = 7,
}

impl Condition {
    pub const ALL: [Condition; 7] = [
        Self::Requester,
        Self::Checks,
        Self::Threads,
        Self::Review,
        Self::Paths,
        Self::Hourly,
        Self::Evidence,
    ];

    pub fn number(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Requester => "requester and head",
            Self::Checks => "required checks",
            Self::Threads => "review threads",
            Self::Review => "its review",
            Self::Paths => "paths and size",
            Self::Hourly => "hourly limit",
            Self::Evidence => "Proofkin evidence",
        }
    }
}

/// The condition that failed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decline {
    pub condition: Condition,
    pub why: String,
}

impl Decline {
    pub fn new(condition: Condition, why: impl Into<String>) -> Self {
        Self {
            condition,
            why: why.into(),
        }
    }

    /// "required checks (condition 2): test failed".
    pub fn text(&self) -> String {
        format!(
            "{} (condition {}): {}",
            self.condition.name(),
            self.condition.number(),
            self.why
        )
    }
}

/// What code found of each condition: what holds, or why it doesn't.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts(BTreeMap<Condition, Result<String, String>>);

impl Facts {
    pub fn set(&mut self, condition: Condition, held: Result<String, String>) {
        self.0.insert(condition, held);
    }

    pub fn get(&self, condition: Condition) -> Option<&Result<String, String>> {
        self.0.get(&condition)
    }

    /// Each condition in words, ✓ where it holds and ✗ where it doesn't, as its owner sees
    /// them before answering.
    pub fn report(&self) -> Vec<String> {
        Condition::ALL
            .iter()
            .map(|c| {
                let (mark, text) = match self.get(*c) {
                    Some(Ok(text)) => ("✓", text.as_str()),
                    Some(Err(why)) => ("✗", why.as_str()),
                    None => ("–", "not checked"),
                };
                format!("{mark} {}. {}: {text}", c.number(), c.name())
            })
            .collect()
    }
}

/// Whether every condition holds: what each says, or the first that failed (or, when none
/// did, the first that wasn't checked). Nothing else decides an automatic approval.
pub fn decide(facts: &Facts) -> Result<Vec<String>, Decline> {
    // Checking stops at the first condition that fails, which can leave a lower-numbered one
    // unchecked: the failure is the reason, not the condition it never reached.
    let failed = Condition::ALL
        .into_iter()
        .find_map(|condition| match facts.get(condition) {
            Some(Err(why)) => Some(Decline::new(condition, why.clone())),
            _ => None,
        });
    if let Some(decline) = failed {
        return Err(decline);
    }
    Condition::ALL
        .into_iter()
        .map(|condition| match facts.get(condition) {
            Some(Ok(text)) => Ok(format!(
                "{}. {}: {text}",
                condition.number(),
                condition.name()
            )),
            _ => Err(Decline::new(condition, "not checked")),
        })
        .collect()
}

/// A check on the head, as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckState {
    pub name: String,
    pub required: bool,
    /// A check run (not a commit status).
    pub run: bool,
    pub state: CheckResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResult {
    Passed,
    Pending,
    Failed,
}

/// The checks of a status check rollup's contexts.
pub fn parse_checks(nodes: &Value) -> Vec<CheckState> {
    nodes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let required = node["isRequired"].as_bool() == Some(true);
            if let Some(name) = node["name"].as_str() {
                let state = match (node["status"].as_str(), node["conclusion"].as_str()) {
                    (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => {
                        CheckResult::Passed
                    }
                    (Some("COMPLETED"), _) => CheckResult::Failed,
                    _ => CheckResult::Pending,
                };
                return Some(CheckState {
                    name: name.to_owned(),
                    required,
                    run: true,
                    state,
                });
            }
            let name = node["context"].as_str()?;
            let state = match node["state"].as_str() {
                Some("SUCCESS") => CheckResult::Passed,
                Some("PENDING" | "EXPECTED") => CheckResult::Pending,
                _ => CheckResult::Failed,
            };
            Some(CheckState {
                name: name.to_owned(),
                required,
                run: false,
                state,
            })
        })
        .collect()
}

fn names(checks: &[&CheckState]) -> String {
    checks
        .iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Condition 2: the required checks passed, with at least one check run; where GitHub
/// requires none, every check (but Proofkin's own status) must pass.
pub fn checks_hold(checks: &[CheckState]) -> Result<String, String> {
    let runs = checks.iter().filter(|c| c.run).count();
    if runs == 0 {
        return Err("GitHub reports no check run on the head".into());
    }
    let required: Vec<&CheckState> = checks.iter().filter(|c| c.required).collect();
    let (counted, which) = if required.is_empty() {
        let all = checks
            .iter()
            .filter(|c| !same(&c.name, super::super::STATUS_CONTEXT))
            .collect();
        (all, "checks (none is required, so every one)")
    } else {
        (required, "required checks")
    };
    let failed: Vec<&CheckState> = counted
        .iter()
        .copied()
        .filter(|c| c.state == CheckResult::Failed)
        .collect();
    if !failed.is_empty() {
        return Err(format!("{} failed", names(&failed)));
    }
    let pending: Vec<&CheckState> = counted
        .iter()
        .copied()
        .filter(|c| c.state == CheckResult::Pending)
        .collect();
    if !pending.is_empty() {
        return Err(format!("{} haven't finished", names(&pending)));
    }
    Ok(format!(
        "{} {which} passed ({}), {}",
        counted.len(),
        names(&counted),
        plural(runs, "check run", "check runs")
    ))
}

/// A review thread on the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub resolved: bool,
    /// Who started it.
    pub author: Option<String>,
}

/// Condition 3: no unresolved review thread counts, outdated or not; those the agent's own
/// review started (`login`'s) don't, since its review found nothing blocking.
pub fn threads_hold(threads: &[Thread], login: &str) -> Result<String, String> {
    let open = threads
        .iter()
        .filter(|t| !t.resolved && !t.author.as_deref().is_some_and(|a| same(a, login)))
        .count();
    if open > 0 {
        return Err(format!(
            "{} unresolved",
            plural(open, "review thread is", "review threads are")
        ));
    }
    Ok("none unresolved".into())
}

/// A changed file, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// Its path before a rename.
    pub previous: Option<String>,
    /// Lines added and deleted.
    pub lines: u64,
}

/// Condition 5: no changed file (or a renamed one's old path) matches a never-approve glob,
/// and the change is within the size limit. `complete` says GitHub listed every file.
pub fn paths_hold(
    files: &[ChangedFile],
    complete: bool,
    policy: &ApprovePolicy,
) -> Result<String, String> {
    if !complete {
        return Err("GitHub couldn't list every changed file".into());
    }
    let globs = policy.never_approve();
    for file in files {
        for path in std::iter::once(&file.path).chain(&file.previous) {
            if let Some(glob) = globs.iter().find(|g| path_matches(g, path)) {
                return Err(format!(
                    "it changes {path}, which matches never-approve {glob}"
                ));
            }
        }
    }
    let lines: u64 = files.iter().map(|f| f.lines).sum();
    let max = policy.max_lines();
    if lines > u64::from(max) {
        return Err(format!("{lines} changed lines, over the limit of {max}"));
    }
    Ok(format!(
        "{} changed in {} (limit {max}), no never-approve path",
        plural(
            usize::try_from(lines).unwrap_or(usize::MAX),
            "line",
            "lines"
        ),
        plural(files.len(), "file", "files")
    ))
}

/// Condition 6: it approved fewer than the hourly limit for this requester and repository in
/// the last hour (`recent`).
pub fn hourly_hold(recent: usize, policy: &ApprovePolicy) -> Result<String, String> {
    let limit = policy.per_hour();
    if recent >= limit as usize {
        return Err(format!(
            "it approved {recent} in the last hour, its limit is {limit}"
        ));
    }
    Ok(format!("{recent} of {limit} in the last hour"))
}

/// Condition 7: the request's evidence verifies: each signed step is a task the requester
/// (`requester_id`, its endpoint id) asked for, signed for exactly its output, whose commit is
/// in the head (`in_head`, by commit); each sign-off is an approval signed for the requester.
pub fn evidence_hold(
    ask: &ApproveAsk,
    requester_id: &str,
    in_head: &BTreeMap<String, bool>,
) -> Result<String, String> {
    if ask.work.is_empty() {
        return Err("the request carries no signed work".into());
    }
    for work in &ask.work {
        let step = &work.step;
        let evidence = &work.evidence;
        if evidence.kind != EvidenceKind::Task {
            return Err(format!("step {step}'s record isn't a task's"));
        }
        if evidence.requester_id != requester_id {
            return Err(format!(
                "step {step}'s work wasn't asked for by the requester"
            ));
        }
        if let Err(error) = evidence.verify_self(&work.output) {
            return Err(format!(
                "step {step}'s signed record doesn't verify: {error}"
            ));
        }
        let Some(commit) = evidence.git.as_ref().and_then(|g| g.commit.as_deref()) else {
            return Err(format!("step {step} committed nothing"));
        };
        if !in_head.get(commit).copied().unwrap_or(false) {
            return Err(format!(
                "step {step}'s signed commit {} isn't in the head",
                short(commit)
            ));
        }
    }
    if let Some(bad) = ask.signoffs.iter().find(|s| !s.checks_out(requester_id)) {
        return Err(format!(
            "sign-off {} isn't an approval signed for the requester",
            bad.step
        ));
    }
    let steps: Vec<&str> = ask.work.iter().map(|w| w.step.as_str()).collect();
    let run = ask
        .run
        .as_deref()
        .map_or_else(String::new, |run| format!("run {run}: "));
    Ok(format!(
        "{run}{} ({}) verified, in the head; {} approved",
        plural(steps.len(), "signed step", "signed steps"),
        steps.join(", "),
        plural(ask.signoffs.len(), "sign-off", "sign-offs")
    ))
}

/// What reviewed, in words: "claude-opus-5.5, code-review".
fn engine_words(review: &ReviewAnswer) -> String {
    let engine = super::super::peer_review::ReviewEngine::parse(&review.engine)
        .map_or_else(|_| review.engine.clone(), |e| e.label());
    match &review.model {
        Some(model) => format!("{model}, {engine}"),
        None => engine,
    }
}

/// Condition 4: its own review of the head commented without requesting changes. A review
/// that requests changes, can't say (Copilot code review), or didn't finish, fails it.
pub fn review_holds(review: &ReviewAnswer) -> Result<String, String> {
    let link = review
        .url
        .as_deref()
        .map_or_else(String::new, |url| format!(" ({url})"));
    match review.outcome {
        ReviewOutcome::Commented => Ok(format!(
            "its review with {} found nothing blocking, {}{link}",
            engine_words(review),
            plural(review.findings, "comment", "comments")
        )),
        ReviewOutcome::ChangesRequested => Err(format!(
            "its review requested changes, {}{link}",
            plural(review.findings, "comment", "comments")
        )),
        ReviewOutcome::CopilotRequested => Err(
            "Copilot code review can't say nothing is blocking: approving automatically needs a \
             model's review (a skill or an agent)"
                .into(),
        ),
        ReviewOutcome::Refused | ReviewOutcome::Failed => Err(format!(
            "its review didn't finish: {}",
            review.error.as_deref().unwrap_or("no reason given")
        )),
    }
}

/// The body of the APPROVE review its owner agreed to (mode `ask`): who approved, and what
/// code checked on which head.
pub fn approval_body(
    by: &str,
    requester: &str,
    ask: &ApproveAsk,
    facts: &Facts,
    review: Option<&ReviewAnswer>,
) -> String {
    let mut body = format!(
        "Approved by {by}'s owner, asked by {requester}'s Proofkin agent, on head {}. What \
         code checked:\n\n",
        short(&ask.head)
    );
    for line in facts.report() {
        body.push_str(&format!("- {line}\n"));
    }
    if let Some(review) = review {
        body.push_str(&format!("\nModel and skill: {}", engine_words(review)));
        if let Some(url) = &review.url {
            body.push_str(&format!(" ({url})"));
        }
        body.push('\n');
    }
    if let Some(run) = &ask.run {
        body.push_str(&format!("Evidence run: {run}\n"));
    }
    body.push_str("\nThe model's review can only find problems: it never waives a condition.");
    body
}

/// The body of an automatic decision's review (#1209): it starts "Automated approval by
/// Proofkin for `owner`: its conditions held", so that readers and audits tell it from a
/// person's, then names each condition as code found it and links the evidence. `by` is the
/// agent's name; with `comment`, it says it is posted as a comment, which counts toward no
/// required review.
pub fn automated_body(
    owner: &str,
    by: &str,
    requester: &str,
    ask: &ApproveAsk,
    facts: &Facts,
    review: Option<&ReviewAnswer>,
    comment: bool,
) -> String {
    let repo = format!("https://{}/{}", ask.host, ask.repo);
    let mut body = format!(
        "{AUTOMATED} {owner}: its conditions held.\n\nNo person decided this: {by}'s Proofkin \
         agent checked every condition its owner set, by code, on head {} of {}#{}, for \
         {requester}'s Proofkin agent:\n\n",
        short(&ask.head),
        ask.repo,
        ask.number
    );
    for line in facts.report() {
        body.push_str(&format!("- {line}\n"));
    }
    let head = format!("{repo}/commit/{}", ask.head);
    body.push_str(&format!(
        "\nEvidence:\n- The head checked: {head}\n- Its checks: {head}/checks\n"
    ));
    if let Some(review) = review {
        body.push_str(&format!("- Model and skill: {}", engine_words(review)));
        if let Some(url) = &review.url {
            body.push_str(&format!(", its review: {url}"));
        }
        body.push('\n');
    }
    let signed = ask.work.iter().filter_map(|work| {
        let git = work.evidence.git.as_ref()?;
        let commit = git.commit.as_deref().filter(|c| commit_ok(c))?;
        Some((&work.step, &work.evidence.signer, commit))
    });
    for (step, signer, commit) in signed {
        body.push_str(&format!(
            "- Signed work of step {step}, by {signer}: {repo}/commit/{commit}\n"
        ));
    }
    if let Some(run) = &ask.run {
        body.push_str(&format!("- Evidence run: {run}\n"));
    }
    if comment {
        body.push_str(&format!(
            "\nPosted as a comment, not an approval: {owner} has Proofkin post its automatic \
             decisions as comments, which count toward no required review.\n"
        ));
    }
    body.push_str("\nThe model's review can only find problems: it never waives a condition.");
    body
}

#[cfg(test)]
mod tests {
    use super::super::tests::{approve_ask, auto, check, file, names, reviewed, signoff};
    use super::*;

    #[test]
    fn each_condition_failing_declines_with_its_reason() {
        let boss = iroh::SecretKey::generate();
        let ask = approve_ask(&boss);
        let policy = auto();
        let held = |c: Condition| (c, Ok::<String, String>(format!("{} ok", c.name())));
        let all: Vec<(Condition, Result<String, String>)> =
            Condition::ALL.iter().map(|c| held(*c)).collect();
        let facts = |failing: Condition, why: &str| {
            let mut facts = Facts::default();
            for (c, held) in &all {
                facts.set(*c, held.clone());
            }
            facts.set(failing, Err(why.to_owned()));
            facts
        };
        // Each condition's own check says why it fails.
        let reasons = [
            (
                Condition::Requester,
                Err("the pull request moved on".into()),
            ),
            (
                Condition::Checks,
                checks_hold(&[check("test", true, true, CheckResult::Failed)]),
            ),
            (
                Condition::Threads,
                threads_hold(
                    &[Thread {
                        resolved: false,
                        author: Some("bob".into()),
                    }],
                    "ada-bot",
                ),
            ),
            (
                Condition::Review,
                review_holds(&reviewed(ReviewOutcome::ChangesRequested)),
            ),
            (
                Condition::Paths,
                paths_hold(&[file(".github/workflows/ci.yml", 1)], true, &policy),
            ),
            (Condition::Hourly, hourly_hold(10, &policy)),
            (
                Condition::Evidence,
                evidence_hold(&ask, &boss.public().to_string(), &BTreeMap::new()),
            ),
        ];
        for (condition, held) in reasons {
            let why = held.expect_err("the condition fails");
            let decline = decide(&facts(condition, &why)).unwrap_err();
            assert_eq!(decline.condition, condition);
            let text = decline.text();
            assert!(
                text.starts_with(&format!(
                    "{} (condition {})",
                    condition.name(),
                    condition.number()
                )) && text.ends_with(&why),
                "{text}"
            );
            let answer = ApproveAnswer::declined_at(ApproveMode::Auto, &decline);
            assert_eq!(answer.outcome, ApproveOutcome::Declined);
            assert_eq!(answer.condition, Some(condition.number()));
        }
        // A condition not checked fails too: nothing approves by default.
        let mut partial = Facts::default();
        partial.set(Condition::Requester, Ok("ok".into()));
        assert_eq!(decide(&partial).unwrap_err().condition, Condition::Checks);
        // The review's other ends fail it as well: only its finding nothing passes.
        for outcome in [
            ReviewOutcome::CopilotRequested,
            ReviewOutcome::Refused,
            ReviewOutcome::Failed,
        ] {
            assert!(review_holds(&reviewed(outcome)).is_err(), "{outcome:?}");
        }
        assert!(review_holds(&reviewed(ReviewOutcome::Commented)).is_ok());
    }

    #[test]
    fn checks_need_a_check_run_and_every_required_check_passed() {
        use CheckResult::{Failed, Passed, Pending};
        // No check run at all: a passing status alone isn't enough.
        assert!(
            checks_hold(&[check("ci/legacy", true, false, Passed)])
                .unwrap_err()
                .contains("no check run")
        );
        // Required ones decide; an optional failure doesn't count.
        let held = checks_hold(&[
            check("test", true, true, Passed),
            check("lint", false, true, Failed),
        ])
        .unwrap();
        assert!(held.contains("1 required checks passed (test)"), "{held}");
        assert!(
            checks_hold(&[check("test", true, true, Pending)])
                .unwrap_err()
                .contains("haven't finished")
        );
        // With none required, every check must pass, but Proofkin's own status.
        assert!(
            checks_hold(&[
                check("test", false, true, Passed),
                check("lint", false, true, Failed)
            ])
            .unwrap_err()
            .contains("lint failed")
        );
        assert!(
            checks_hold(&[
                check("test", false, true, Passed),
                check("proofkin", false, false, Pending)
            ])
            .is_ok()
        );
        // GitHub's rollup, read.
        let parsed = parse_checks(&json!([
            {"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true},
            {"name": "e2e", "status": "IN_PROGRESS", "conclusion": null, "isRequired": false},
            {"context": "ci/old", "state": "ERROR", "isRequired": false},
        ]));
        assert_eq!(
            parsed,
            vec![
                check("test", true, true, Passed),
                check("e2e", false, true, Pending),
                check("ci/old", false, false, Failed),
            ]
        );
        // Unresolved threads count, except those its own review started.
        let threads = [
            Thread {
                resolved: true,
                author: Some("bob".into()),
            },
            Thread {
                resolved: false,
                author: Some("Ada-Bot".into()),
            },
        ];
        assert!(threads_hold(&threads, "ada-bot").is_ok());
    }

    #[test]
    fn never_approve_paths_and_the_size_limit_decline() {
        let policy = auto();
        // The defaults: workflows, code owners and Proofkin's policy files.
        for path in [
            ".github/workflows/ci.yml",
            "CODEOWNERS",
            "docs/CODEOWNERS",
            ".proofkin/settings.json",
            "evidence/claims.json",
            "evidence/claims/1128-x.json",
        ] {
            let why = paths_hold(&[file(path, 1)], true, &policy).unwrap_err();
            assert!(why.contains(path), "{why}");
        }
        // The owner's own globs add to them, and a rename's old path counts.
        let mine = ApprovePolicy {
            never: names(&["*.lock", "infra/"]),
            ..auto()
        };
        assert!(paths_hold(&[file("Cargo.lock", 1)], true, &mine).is_err());
        assert!(paths_hold(&[file("Cargo.lock", 1)], true, &policy).is_ok());
        let renamed = ChangedFile {
            previous: Some("infra/main.tf".into()),
            ..file("ops/main.tf", 1)
        };
        assert!(paths_hold(&[renamed], true, &mine).is_err());
        // 1,000 changed lines by default; the owner's limit otherwise.
        assert!(
            paths_hold(
                &[file("src/a.rs", 600), file("src/b.rs", 400)],
                true,
                &policy
            )
            .is_ok()
        );
        let why = paths_hold(
            &[file("src/a.rs", 601), file("src/b.rs", 400)],
            true,
            &policy,
        )
        .unwrap_err();
        assert!(
            why.contains("1001 changed lines, over the limit of 1000"),
            "{why}"
        );
        let small = ApprovePolicy {
            max_lines: Some(10),
            ..auto()
        };
        assert!(paths_hold(&[file("src/a.rs", 11)], true, &small).is_err());
        // Files GitHub couldn't list all of can't be checked.
        assert!(paths_hold(&[], false, &policy).is_err());
    }

    #[test]
    fn the_hourly_limit_declines_once_reached() {
        let policy = auto();
        assert!(hourly_hold(9, &policy).is_ok());
        let why = hourly_hold(10, &policy).unwrap_err();
        assert!(why.contains("its limit is 10"), "{why}");
        let mine = ApprovePolicy {
            per_hour: Some(2),
            ..auto()
        };
        assert!(hourly_hold(1, &mine).is_ok());
        assert!(hourly_hold(2, &mine).is_err());
    }

    #[test]
    fn evidence_verifies_the_signed_work_is_in_the_head_and_its_signoffs_approved() {
        let boss = iroh::SecretKey::generate();
        let id = boss.public().to_string();
        let ask = approve_ask(&boss);
        let in_head: BTreeMap<String, bool> = [("c0ffee".to_owned(), true)].into();
        let held = evidence_hold(&ask, &id, &in_head).unwrap();
        assert!(held.contains("1 signed step (impl) verified"), "{held}");
        assert!(held.contains("1 sign-off approved"), "{held}");
        // The commit isn't in the head.
        let elsewhere: BTreeMap<String, bool> = [("c0ffee".to_owned(), false)].into();
        assert!(
            evidence_hold(&ask, &id, &elsewhere)
                .unwrap_err()
                .contains("isn't in the head")
        );
        // Another requester's work.
        let other = iroh::SecretKey::generate().public().to_string();
        assert!(
            evidence_hold(&ask, &other, &in_head)
                .unwrap_err()
                .contains("wasn't asked for by the requester")
        );
        // Output changed after signing.
        let mut forged = ask.clone();
        forged.work[0].output = "Something else".into();
        assert!(
            evidence_hold(&forged, &id, &in_head)
                .unwrap_err()
                .contains("doesn't verify")
        );
        // A rejected sign-off.
        let mut rejected = ask.clone();
        rejected.signoffs = vec![signoff(&boss, false)];
        assert!(
            evidence_hold(&rejected, &id, &in_head)
                .unwrap_err()
                .contains("sign-off ok")
        );
        // No signed work at all.
        let mut bare = ask.clone();
        bare.work.clear();
        assert!(
            evidence_hold(&bare, &id, &in_head)
                .unwrap_err()
                .contains("no signed work")
        );
    }
}
