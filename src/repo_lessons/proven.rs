//! Which CI-fix rounds fixed what they say (#4149): a round's fact is recorded as it pushes its
//! fix, before CI ran on it, so a gathering asks GitHub how the checks it names went there.
//!
//! A fact counts only if every check it names passed in its first run on the fix's commit, or on
//! a merge commit CI ran for that commit: the merge of the pull request's base that the round's
//! push put on the fix (#2804), or the commit the pull request merged as when that merges the
//! fix. A check that failed first and passed when it ran again on the same commit is flaky, and
//! one that passed only on a later commit was fixed by that commit.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::{Github, Kind, MAX_NAME, MergedPull, Observed, full_commit, git, line, name};
use crate::github::Repo;

const PER_PAGE: usize = 100;
/// The most pages of one list a gathering reads; a longer list fails it.
const MAX_PAGES: usize = 20;

/// How one attempt of a check went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attempt {
    Passed,
    Failed,
    /// It hasn't finished, or it was skipped, cancelled or neutral.
    NoResult,
}

/// How a check went on one commit, or on a fix's commit and its merge commits together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Its first run passed.
    Passed,
    /// It neither passed nor failed there.
    NoResult,
    /// It failed there, or its first run can't be told.
    Refused,
}

/// Each check's verdict, by its name as a fact keeps it.
type Verdicts = BTreeMap<String, Verdict>;

/// A merge commit, and the commit it merged that CI ran it for.
struct Merge {
    commit: String,
    of: String,
}

/// `pull`, which merged as `merged`, with only the CI-fix rounds whose checks GitHub says passed
/// in their first run. Its other rounds stay as they are, and each round keeps its id. When
/// GitHub can't be read, also why: that CI-fix round and the later ones are left out, but never
/// the other rounds, whose facts the boss keeps only until the run ends.
pub(super) async fn proven(
    github: &dyn Github,
    repo: &Repo,
    pull: &MergedPull,
    merged: &str,
) -> (MergedPull, Option<String>) {
    let mut merges = None;
    let mut unread = None;
    let mut rounds = Vec::new();
    for round in &pull.rounds {
        if round.fact.kind == Kind::CiFix {
            if unread.is_some() || !full_commit(&round.commit) {
                continue;
            }
            let passed = async {
                if merges.is_none() {
                    merges = Some(merge_commits(github, repo, pull.pull.number, merged).await?);
                }
                let merges = merges.as_deref().unwrap_or_default();
                fixed(github, repo, &round.fact, &round.commit, merges).await
            };
            match passed.await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    unread = Some(line(&format!("{error:#}")));
                    continue;
                }
            }
        }
        rounds.push(round.clone());
    }
    let pull = MergedPull {
        rounds,
        ..pull.clone()
    };
    (pull, unread)
}

/// The merge commits CI may have run for a commit of pull request `number`: those on its branch,
/// each for its first parent, and `merged` if it is one, for the commits it merged.
async fn merge_commits(
    github: &dyn Github,
    repo: &Repo,
    number: u64,
    merged: &str,
) -> Result<Vec<Merge>> {
    let sha = |value: &Value| {
        let sha = value["sha"].as_str().filter(|sha| full_commit(sha));
        sha.map(str::to_owned)
            .context("GitHub didn't name a commit of the pull request")
    };
    let path = format!("repos/{}/pulls/{number}/commits?", repo.slug);
    let mut merges = Vec::new();
    for commit in rows(github, &path, None).await? {
        let parents = commit["parents"]
            .as_array()
            .context("GitHub didn't give a commit's parents")?;
        if parents.len() > 1 {
            merges.push(Merge {
                commit: sha(&commit)?,
                of: sha(&parents[0])?,
            });
        }
    }
    let line = git(&repo.path, &["rev-list", "--parents", "-n", "1", merged]).await?;
    // The commit itself, the base it merged into, then what it merged.
    for of in line.split_whitespace().skip(2) {
        merges.push(Merge {
            commit: merged.to_owned(),
            of: of.to_owned(),
        });
    }
    Ok(merges)
}

/// Whether every check `fact` names passed in its first run on `commit` or on one of the
/// `merges` of it, and was refused on none of them.
async fn fixed(
    github: &dyn Github,
    repo: &Repo,
    fact: &Observed,
    commit: &str,
    merges: &[Merge],
) -> Result<bool> {
    let mut all = verdicts(github, repo, commit).await?;
    for merge in merges {
        if !merge.of.eq_ignore_ascii_case(commit) {
            continue;
        }
        for (check, there) in verdicts(github, repo, &merge.commit).await? {
            let verdict = all.entry(check).or_insert(Verdict::NoResult);
            *verdict = match (*verdict, there) {
                (Verdict::Refused, _) | (_, Verdict::Refused) => Verdict::Refused,
                (Verdict::Passed, _) | (_, Verdict::Passed) => Verdict::Passed,
                _ => Verdict::NoResult,
            };
        }
    }
    let named = named(&fact.check, &all);
    Ok(!named.is_empty() && named.iter().all(|verdict| *verdict == Verdict::Passed))
}

/// The verdicts of the checks `check` names: a fact joins its checks' names with ", ", which a
/// name can hold too (as a matrix job's), so every way to read it whole as names in `verdicts`
/// counts. None when it can't be read so: a check is missing there, or the fact cut its names.
fn named(check: &str, verdicts: &Verdicts) -> Vec<Verdict> {
    // A cut that left a space last lost it when the fact was cleaned again.
    if check.chars().count() + 1 >= MAX_NAME {
        return Vec::new();
    }
    let parts: Vec<&str> = check.split(", ").collect();
    let names: Vec<(Vec<&str>, Verdict)> = verdicts
        .iter()
        .map(|(name, verdict)| (name.split(", ").collect(), *verdict))
        .collect();
    let fits = |at: usize, name: &[&str]| parts[at..].starts_with(name);
    // Where a name can start after whole names, and where whole names lead to the end.
    let mut starts = vec![false; parts.len() + 1];
    let mut ends = starts.clone();
    starts[0] = true;
    ends[parts.len()] = true;
    for at in 0..parts.len() {
        for (name, _) in names.iter().filter(|(name, _)| fits(at, name)) {
            starts[at + name.len()] |= starts[at];
        }
    }
    for at in (0..parts.len()).rev() {
        ends[at] = names
            .iter()
            .any(|(name, _)| fits(at, name) && ends[at + name.len()]);
    }
    let mut found = Vec::new();
    for at in (0..parts.len()).filter(|at| starts[*at]) {
        for (name, verdict) in &names {
            if fits(at, name) && ends[at + name.len()] {
                found.push(*verdict);
            }
        }
    }
    found
}

/// How each check run and commit status went on `commit`. Checks of one name in several check
/// suites (two workflows, or one started twice) can't be told apart, so each has to have passed.
async fn verdicts(github: &dyn Github, repo: &Repo, commit: &str) -> Result<Verdicts> {
    let at = format!("repos/{}/commits/{commit}", repo.slug);
    // The attempts of each check, by its name and suite (none for a status), each with its ID.
    let mut checks: BTreeMap<_, Vec<(Option<u64>, Attempt)>> = BTreeMap::new();
    // By default GitHub lists only the latest attempt of each check.
    let path = format!("{at}/check-runs?filter=all&");
    for run in rows(github, &path, Some("check_runs")).await? {
        let check = run["name"].as_str().context("GitHub didn't name a check")?;
        let attempt = match crate::pulls::ci::check_run_conclusion(&run).as_deref() {
            Some("SUCCESS") => Attempt::Passed,
            Some("FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE") => Attempt::Failed,
            _ => Attempt::NoResult,
        };
        let key = (check.to_owned(), Some(run["check_suite"]["id"].as_u64()));
        let attempts = checks.entry(key).or_default();
        attempts.push((run["id"].as_u64(), attempt));
    }
    for status in rows(github, &format!("{at}/statuses?"), None).await? {
        let check = status["context"]
            .as_str()
            .context("GitHub didn't name a commit status")?;
        let attempts = checks.entry((check.to_owned(), None)).or_default();
        // A status is pending while its run goes on: its first result is its first run's.
        let attempt = match status["state"].as_str() {
            Some("success") => Attempt::Passed,
            Some("failure" | "error") => Attempt::Failed,
            _ => continue,
        };
        attempts.push((status["id"].as_u64(), attempt));
    }
    let mut all = Verdicts::new();
    for ((check, _), attempts) in checks {
        let here = first_run(attempts);
        let shown = name(&crate::pulls::ci::shown_name(&check));
        let verdict = all.entry(shown).or_insert(here);
        *verdict = match (*verdict, here) {
            (Verdict::Refused, _) | (_, Verdict::Refused) => Verdict::Refused,
            (Verdict::NoResult, _) | (_, Verdict::NoResult) => Verdict::NoResult,
            _ => Verdict::Passed,
        };
    }
    Ok(all)
}

/// The verdict of one check's `attempts` on a commit, each with its ID: a later one's is greater.
fn first_run(mut attempts: Vec<(Option<u64>, Attempt)>) -> Verdict {
    if attempts.len() > 1 && attempts.iter().any(|(id, _)| id.is_none()) {
        return Verdict::Refused;
    }
    attempts.sort_by_key(|(id, _)| *id);
    match attempts.first() {
        Some((_, Attempt::Passed)) => Verdict::Passed,
        _ if attempts.iter().any(|(_, a)| *a == Attempt::Failed) => Verdict::Refused,
        _ => Verdict::NoResult,
    }
}

/// Every row of the list GitHub gives at `path`, which ends in `?` or `&`: its answer's `key`,
/// or the answer itself. An answer without the list, or with fewer rows than it says there are,
/// is an error, never an empty list.
async fn rows(github: &dyn Github, path: &str, key: Option<&str>) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    for page in 1..=MAX_PAGES {
        let endpoint = format!("{path}per_page={PER_PAGE}&page={page}");
        let mut answer = github.read(&endpoint).await?;
        let total = answer["total_count"].as_u64();
        let list = match key {
            Some(key) => answer.get_mut(key).and_then(Value::as_array_mut),
            None => answer.as_array_mut(),
        };
        let list = list.with_context(|| format!("GitHub gave no list for {endpoint}"))?;
        let last = list.len() < PER_PAGE;
        all.append(list);
        if last {
            ensure!(
                total.is_none_or(|total| all.len() as u64 >= total),
                "GitHub left rows out of its list for {endpoint}"
            );
            return Ok(all);
        }
    }
    bail!("GitHub lists too many rows for {path}")
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::super::tests::{
        FakeGithub, Gathering, LOG, answer, facts_in, gathering, github, merged_run, run_git, told,
    };
    use super::super::{Thread, gather_each, lessons, merged_pulls};
    use super::*;
    use crate::factory::draft::tests::Scripted;

    const BOTH: [&str; 2] = ["ci-1", "review-1"];
    const REVIEW: [&str; 1] = ["review-1"];

    /// The commit the round's push published: the pull request's base merged into the fix.
    fn merge() -> String {
        "d4".repeat(20)
    }

    fn ci_fix(g: &Gathering, check: &str) {
        let fact = Observed::ci_fix(check, LOG, &g.fix, &[]);
        told(&g.trace, "ship", Some(12), fact);
    }

    fn review(g: &Gathering) {
        let thread = Thread::new("src/lib.rs:3", ["Name it after what it sums."]);
        let fact = Observed::review(vec![thread], &"c2".repeat(20), &[]);
        told(&g.trace, "ship", Some(12), fact);
    }

    /// Gathers from `g`'s pull request with `github`: the rounds the model was offered, empty
    /// when it wasn't asked, and what was noticed.
    async fn gathered(g: &Gathering, github: &FakeGithub) -> (Vec<String>, Vec<String>) {
        let run = merged_run(&g.plan, &"b".repeat(40));
        let pulls = merged_pulls(&g.plan, &run, &g.trace);
        let model = Scripted::new(&[answer(json!([]))]);
        let notices = Mutex::new(Vec::new());
        let notice = |line: String| notices.lock().unwrap().push(line);
        gather_each(Some(&model), github, &g.profile, &pulls, &run, 1, &notice)
            .await
            .unwrap();
        let mut offered = Vec::new();
        for (task, _) in model.asked() {
            for round in facts_in(&task.prompt)["rounds"].as_array().unwrap() {
                offered.push(round["round"].as_str().unwrap().to_owned());
            }
        }
        (offered, notices.into_inner().unwrap())
    }

    /// The rounds offered of a CI fix of `check` and a review round, which GitHub's checks don't
    /// change, once `ran` says how they went for the fix commit it gets.
    async fn offered(check: &str, ran: impl FnOnce(&FakeGithub, &str)) -> Vec<String> {
        let g = gathering().await;
        ci_fix(&g, check);
        review(&g);
        let github = github("MERGED", &g.merged);
        ran(&github, &g.fix);
        let (offered, notices) = gathered(&g, &github).await;
        assert!(notices.is_empty(), "{notices:?}");
        offered
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_first_passed_on_the_fix_commit_is_offered() {
        let passed = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "success");
        });
        assert_eq!(passed.await, BOTH);
        // Its first run counts, not its latest.
        let again = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "success");
            github.ran(fix, "test", 1, "failure");
        });
        assert_eq!(again.await, BOTH);
        let status = offered("ci/build", |github, fix| {
            github.status(fix, "ci/build", "pending");
            github.status(fix, "ci/build", "success");
        });
        assert_eq!(status.await, BOTH);
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_first_passed_on_the_merge_commit_ci_ran_for_it_is_offered() {
        // The round's push published a merge of the base into the fix.
        let pushed = offered("test", |github, fix| {
            github.commits(12, &[(fix, &["a0"]), (&merge(), &[fix, "a1"])]);
            github.ran(&merge(), "test", 1, "success");
        });
        assert_eq!(pushed.await, BOTH);

        // The pull request's own merge commit merged the fix.
        let mut g = gathering().await;
        let (dir, base) = (g.repo.path.clone(), g.merged.clone());
        let tree = run_git(&dir, &["rev-parse", "HEAD^{tree}"]).await;
        let fix = run_git(&dir, &["commit-tree", &tree, "-p", &base, "-m", "Fix"]).await;
        let merging = ["commit-tree", &tree, "-p", &base, "-p", &fix, "-m", "Merge"];
        g.merged = run_git(&dir, &merging).await;
        g.fix = fix;
        ci_fix(&g, "test");
        let github = github("MERGED", &g.merged);
        github.ran(&g.merged, "test", 1, "success");
        assert_eq!(gathered(&g, &github).await.0, ["ci-1"]);
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_failed_again_on_the_fix_or_its_merge_commit_is_not_offered() {
        let fix = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "failure");
        });
        assert_eq!(fix.await, REVIEW);
        let merged = offered("test", |github, fix| {
            github.commits(12, &[(&merge(), &[fix, "a1"])]);
            github.ran(fix, "test", 1, "success");
            github.ran(&merge(), "test", 2, "failure");
        });
        assert_eq!(merged.await, REVIEW);
        let status = offered("ci/build", |github, fix| {
            github.status(fix, "ci/build", "failure");
        });
        assert_eq!(status.await, REVIEW);
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_passed_only_when_run_again_on_the_same_commit_is_not_offered() {
        let fix = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "failure");
            github.ran(fix, "test", 1, "success");
        });
        assert_eq!(fix.await, REVIEW);
        let merged = offered("test", |github, fix| {
            github.commits(12, &[(&merge(), &[fix, "a1"])]);
            github.ran(&merge(), "test", 1, "failure");
            github.ran(&merge(), "test", 1, "success");
        });
        assert_eq!(merged.await, REVIEW);
        let status = offered("ci/build", |github, fix| {
            for state in ["pending", "failure", "pending", "success"] {
                github.status(fix, "ci/build", state);
            }
        });
        assert_eq!(status.await, REVIEW);
        // The failed first run is past GitHub's first page.
        let paged = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "failure");
            for other in 0..PER_PAGE {
                github.ran(fix, &format!("other {other}"), 1, "success");
            }
            github.ran(fix, "test", 1, "success");
        });
        assert_eq!(paged.await, REVIEW);
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_passed_only_on_a_later_commit_is_not_offered() {
        let later = "e5".repeat(20);
        for first in [Some("failure"), None] {
            let offered = offered("test", |github, fix| {
                // The merge of the base into the later commit isn't one of the fix.
                github.commits(12, &[(&later, &[fix]), (&merge(), &[&later, "a1"])]);
                if let Some(first) = first {
                    github.ran(fix, "test", 1, first);
                }
                github.ran(&later, "test", 2, "success");
                github.ran(&merge(), "test", 3, "success");
            });
            assert_eq!(offered.await, REVIEW, "{first:?}");
        }
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_has_no_finished_result_there_is_not_offered() {
        let missing = offered("test", |github, fix| {
            github.ran(fix, "lint", 1, "success");
        });
        assert_eq!(missing.await, REVIEW);
        for conclusion in ["", "skipped", "cancelled", "neutral"] {
            let offered = offered("test", |github, fix| {
                github.ran(fix, "test", 1, conclusion);
            });
            assert_eq!(offered.await, REVIEW, "{conclusion:?}");
        }
        let pending = offered("ci/build", |github, fix| {
            github.status(fix, "ci/build", "pending");
        });
        assert_eq!(pending.await, REVIEW);
        // Without another round, the model isn't asked.
        let g = gathering().await;
        ci_fix(&g, "test");
        let github = github("MERGED", &g.merged);
        assert_eq!(gathered(&g, &github).await, (Vec::new(), Vec::new()));
        assert!(g.audit().is_empty());
    }

    #[tokio::test]
    async fn review_rounds_and_checks_fixed_within_a_step_are_offered_without_asking_for_checks() {
        let g = gathering().await;
        review(&g);
        let fact = Observed {
            kind: Kind::CheckFixed,
            attempts: Some((1, 2)),
            ..Observed::ci_fix("test", LOG, "", &[])
        };
        told(&g.trace, "build", None, fact);
        let github = github("MERGED", &g.merged);
        github.refuse_reads("repos/");
        let (offered, notices) = gathered(&g, &github).await;
        assert_eq!(offered, ["review-1", "check-1"]);
        assert!(notices.is_empty(), "{notices:?}");
    }

    #[tokio::test]
    async fn a_ci_fix_naming_several_checks_is_offered_only_when_each_first_passed() {
        let named = "test (linux, stable), lint";
        for (lint, expected) in [
            (Some("success"), BOTH.as_slice()),
            (Some("failure"), REVIEW.as_slice()),
            (Some("skipped"), REVIEW.as_slice()),
            (None, REVIEW.as_slice()),
        ] {
            let offered = offered(named, |github, fix| {
                github.ran(fix, "test (linux, stable)", 1, "success");
                if let Some(lint) = lint {
                    github.ran(fix, "lint", 1, lint);
                }
            });
            assert_eq!(offered.await, expected, "{lint:?}");
        }
        // Two workflows have a job of that name: which one the fact names can't be told.
        let twice = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "success");
            github.ran(fix, "test", 2, "failure");
        });
        assert_eq!(twice.await, REVIEW);
        // A fact that cut its checks' names may name one that isn't shown.
        let long = "x".repeat(MAX_NAME);
        let both = format!("{long}, lint");
        let cut = offered(&both, |github, fix| {
            github.ran(fix, &long, 1, "success");
        });
        assert_eq!(cut.await, REVIEW);
    }

    #[tokio::test]
    async fn a_failed_read_of_a_ci_fixs_checks_leaves_out_only_the_ci_fix_and_says_why() {
        let reads = ["/pulls/12/commits", "/check-runs", "/statuses"];
        for refused in reads {
            let g = gathering().await;
            ci_fix(&g, "test");
            review(&g);
            let github = github("MERGED", &g.merged);
            github.ran(&g.fix, "test", 1, "success");
            github.refuse_reads(refused);
            let (offered, notices) = gathered(&g, &github).await;
            assert_eq!(offered, REVIEW, "{refused}");
            let [notice] = notices.as_slice() else {
                panic!("one notice: {notices:?}")
            };
            let left_out = "Left out CI fixes whose checks couldn't be read from GitHub: GET ";
            assert!(notice.contains(left_out), "{notice}");
        }

        // Without another round, the model isn't asked.
        let g = gathering().await;
        ci_fix(&g, "test");
        for refused in reads {
            let github = github("MERGED", &g.merged);
            github.ran(&g.fix, "test", 1, "success");
            github.refuse_reads(refused);
            let (offered, notices) = gathered(&g, &github).await;
            assert!(offered.is_empty(), "{refused}: {offered:?}");
            let [notice] = notices.as_slice() else {
                panic!("one notice: {notices:?}")
            };
            let failed = "Pull request #12 of acme/app: couldn't gather development lessons: ";
            assert!(notice.starts_with(failed), "{notice}");
        }
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
        // It doesn't count as gathered.
        let github = github("MERGED", &g.merged);
        github.ran(&g.fix, "test", 1, "success");
        assert_eq!(gathered(&g, &github).await.0, ["ci-1"]);
    }

    #[tokio::test]
    async fn an_old_ci_fix_fact_without_its_commit_loads_and_is_not_offered() {
        let g = gathering().await;
        let old = json!({ "kind": "ci_fix", "check": "test", "error": "it failed" });
        let old: Observed = serde_json::from_value(old).unwrap();
        told(&g.trace, "ship", Some(12), old);
        review(&g);
        let github = github("MERGED", &g.merged);
        github.ran(&g.fix, "test", 1, "success");
        let (offered, notices) = gathered(&g, &github).await;
        assert_eq!(offered, REVIEW);
        assert!(notices.is_empty(), "{notices:?}");
    }
}
