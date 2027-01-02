//! Which CI-fix rounds fixed what they say (#4149): a round's fact is recorded as it pushes its
//! fix, before CI ran on it, so a gathering asks GitHub how the checks it names went there.
//!
//! A fact counts only if every check it names passed in its first run on the fix's commit, or on
//! a merge commit CI ran for that commit: the merge of the pull request's base that the round's
//! push put on the fix (#2804), as the fact names it, or the commit the pull request merged as
//! when that merges the fix, or that published merge of it. A check that failed first and passed
//! when it ran again on the same commit is flaky, and one that passed only on a later commit,
//! such as another merge into the fix, was fixed by that commit. A check whose first run can't
//! be told doesn't count, nor does a fact without the digests of its checks' exact names, as an
//! older worker's: the names it shows are cleaned, so each can be another check's too.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::{Github, Kind, MergedPull, Observed, full_commit, git, line};
use crate::evidence::sha256_hex;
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

/// Each check's verdict, by the digest of its exact name, as a fact keeps it.
type Verdicts = BTreeMap<String, Verdict>;

/// A merge commit, and the commit it merged that CI ran it for.
struct Merge {
    commit: String,
    of: String,
    /// It is on the pull request's branch, where it can merge later work too: it counts only
    /// for the round that published it.
    on_branch: bool,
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
            let named = !round.fact.checks.is_empty() && full_commit(&round.commit);
            if unread.is_some() || !named {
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
                on_branch: true,
            });
        }
    }
    let line = git(&repo.path, &["rev-list", "--parents", "-n", "1", merged]).await?;
    // The commit itself, the base it merged into, then what it merged.
    for of in line.split_whitespace().skip(2) {
        merges.push(Merge {
            commit: merged.to_owned(),
            of: of.to_owned(),
            on_branch: false,
        });
    }
    Ok(merges)
}

/// Whether every check `fact` names passed in its first run on `commit` or on one of the
/// `merges` of it, and was refused on none of them. Of those on the branch, only the one the
/// fact says its round published counts, and the pull request's own merge commit counts too when
/// it merges that one, not later work on it.
async fn fixed(
    github: &dyn Github,
    repo: &Repo,
    fact: &Observed,
    commit: &str,
    merges: &[Merge],
) -> Result<bool> {
    let mut all = verdicts(github, repo, commit).await?;
    let of_fix = |merge: &Merge| merge.of.eq_ignore_ascii_case(commit);
    let is_published = |merge: &Merge| {
        merge.on_branch && of_fix(merge) && merge.commit.eq_ignore_ascii_case(&fact.merge)
    };
    let published = merges.iter().any(is_published);
    for merge in merges {
        let counts = if merge.on_branch {
            is_published(merge)
        } else {
            of_fix(merge) || (published && merge.of.eq_ignore_ascii_case(&fact.merge))
        };
        if !counts {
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
    let passed = |check: &String| all.get(check) == Some(&Verdict::Passed);
    Ok(!fact.checks.is_empty() && fact.checks.iter().all(passed))
}

/// How each check run and commit status went on `commit`. Checks of one name in several check
/// suites (two workflows, or one started twice) can't be told apart, so each has to have passed.
async fn verdicts(github: &dyn Github, repo: &Repo, commit: &str) -> Result<Verdicts> {
    let at = format!("repos/{}/commits/{commit}", repo.slug);
    // The attempts of each check run, by its name and suite, and the states of each status, by
    // its context, each with its ID.
    let mut checks: BTreeMap<_, Vec<(Option<u64>, Attempt)>> = BTreeMap::new();
    let mut statuses: BTreeMap<_, Vec<(Option<u64>, Attempt)>> = BTreeMap::new();
    let mut found = Vec::new();
    // By default GitHub lists only the latest attempt of each check.
    let path = format!("{at}/check-runs?filter=all&");
    for run in rows(github, &path, Some("check_runs")).await? {
        let check = run["name"].as_str().context("GitHub didn't name a check")?;
        let attempt = match crate::pulls::ci::check_run_conclusion(&run).as_deref() {
            Some("SUCCESS") => Attempt::Passed,
            Some("FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE") => Attempt::Failed,
            _ => Attempt::NoResult,
        };
        // Only a GitHub Actions job is sure to run again as a new check run: another app may
        // update the one it has, whose pass then hides the failure before it.
        if attempt == Attempt::Passed && !is_actions_job(repo, &run) {
            found.push((check.to_owned(), Verdict::Refused));
            continue;
        }
        let key = (check.to_owned(), run["check_suite"]["id"].as_u64());
        let attempts = checks.entry(key).or_default();
        attempts.push((run["id"].as_u64(), attempt));
    }
    for status in rows(github, &format!("{at}/statuses?"), None).await? {
        let check = status["context"]
            .as_str()
            .context("GitHub didn't name a commit status")?;
        let state = match status["state"].as_str() {
            Some("success") => Attempt::Passed,
            Some("failure" | "error") => Attempt::Failed,
            _ => Attempt::NoResult,
        };
        let states = statuses.entry(check.to_owned()).or_default();
        states.push((status["id"].as_u64(), state));
    }
    for ((check, _), attempts) in checks {
        found.push((check, first_run(attempts)));
    }
    for (check, states) in statuses {
        found.push((check, first_status(states)));
    }
    let mut all = Verdicts::new();
    for (check, here) in found {
        let verdict = all.entry(sha256_hex(check.as_bytes())).or_insert(here);
        *verdict = match (*verdict, here) {
            (Verdict::Refused, _) | (_, Verdict::Refused) => Verdict::Refused,
            (Verdict::NoResult, _) | (_, Verdict::NoResult) => Verdict::NoResult,
            _ => Verdict::Passed,
        };
    }
    Ok(all)
}

/// Whether check run `run` is a GitHub Actions job's: its ID is the job's. A workflow can also
/// make check runs of its own as the same app, and update them.
fn is_actions_job(repo: &Repo, run: &Value) -> bool {
    let job = run["details_url"]
        .as_str()
        .filter(|_| run["app"]["slug"] == "github-actions")
        .and_then(|url| crate::pulls::ci::actions_job(&repo.host, &repo.slug, url));
    job.is_some_and(|(_, job)| run["id"].as_u64() == Some(job.get()))
}

/// `found` in the order it was made, each with its ID: a later one's is greater. None when the
/// order can't be told.
fn in_order(mut found: Vec<(Option<u64>, Attempt)>) -> Option<Vec<Attempt>> {
    if found.len() > 1 && found.iter().any(|(id, _)| id.is_none()) {
        return None;
    }
    found.sort_by_key(|(id, _)| *id);
    Some(found.into_iter().map(|(_, attempt)| attempt).collect())
}

/// The verdict of one check's `attempts` on a commit, each with its ID.
fn first_run(attempts: Vec<(Option<u64>, Attempt)>) -> Verdict {
    let Some(attempts) = in_order(attempts) else {
        return Verdict::Refused;
    };
    match attempts.first() {
        Some(Attempt::Passed) => Verdict::Passed,
        _ if attempts.contains(&Attempt::Failed) => Verdict::Refused,
        _ => Verdict::NoResult,
    }
}

/// The verdict of one commit status's `states`, each with its ID. They don't say which run set
/// each, so a pass is the first run's only when no other run can have started before it: it
/// follows at most one pending state, and another result only follows a later pending one.
fn first_status(states: Vec<(Option<u64>, Attempt)>) -> Verdict {
    use Attempt::{NoResult, Passed};
    match in_order(states).as_deref() {
        Some([Passed] | [NoResult, Passed] | [NoResult, Passed, NoResult, ..]) => Verdict::Passed,
        Some(states) if states.iter().all(|state| *state == NoResult) => Verdict::NoResult,
        _ => Verdict::Refused,
    }
}

/// Every row of the list GitHub gives at `path`, which ends in `?` or `&`: its answer's `key`,
/// or the answer itself. An answer without the list, or with fewer rows than it says there are,
/// is an error, never an empty list.
pub(super) async fn rows(github: &dyn Github, path: &str, key: Option<&str>) -> Result<Vec<Value>> {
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
    use super::super::{MAX_NAME, Thread, gather_each, lessons, merged_pulls};
    use super::*;
    use crate::factory::draft::tests::Scripted;
    use crate::pulls::ci::shown_name;

    const BOTH: [&str; 2] = ["ci-1", "review-1"];
    const REVIEW: [&str; 1] = ["review-1"];

    /// The commit the round's push published: the pull request's base merged into the fix.
    fn merge() -> String {
        "d4".repeat(20)
    }

    /// The fact of a CI fix of `checks` whose push published `merge` on it, if one.
    fn fact(g: &Gathering, checks: &[&str], merge: Option<&str>) -> Observed {
        let shown: Vec<String> = checks.iter().map(|check| shown_name(check)).collect();
        let digest = |check: &&str| sha256_hex(check.as_bytes());
        let digests: Vec<String> = checks.iter().map(digest).collect();
        Observed::ci_fix(&shown.join(", "), LOG, &g.fix, &[])
            .of_checks(&digests)
            .published(merge)
    }

    fn ci_fix(g: &Gathering, check: &str) {
        told(
            &g.trace,
            "ship",
            Some(12),
            fact(g, &[check], Some(&merge())),
        );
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
        offered_for(|g| fact(g, &[check], Some(&merge())), ran).await
    }

    /// [`offered`], of the CI fix with the fact `told_of` gives.
    async fn offered_for(
        told_of: impl FnOnce(&Gathering) -> Observed,
        ran: impl FnOnce(&FakeGithub, &str),
    ) -> Vec<String> {
        let g = gathering().await;
        told(&g.trace, "ship", Some(12), told_of(&g));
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
        let named = ["test (linux, stable)", "lint"];
        for (lint, expected) in [
            (Some("success"), BOTH.as_slice()),
            (Some("failure"), REVIEW.as_slice()),
            (Some("skipped"), REVIEW.as_slice()),
            (None, REVIEW.as_slice()),
        ] {
            let offered = offered_for(
                |g| fact(g, &named, None),
                |github, fix| {
                    github.ran(fix, "test (linux, stable)", 1, "success");
                    if let Some(lint) = lint {
                        github.ran(fix, "lint", 1, lint);
                    }
                },
            );
            assert_eq!(offered.await, expected, "{lint:?}");
        }
        // Two workflows have a job of that name: which one the fact names can't be told.
        let twice = offered("test", |github, fix| {
            github.ran(fix, "test", 1, "success");
            github.ran(fix, "test", 2, "failure");
        });
        assert_eq!(twice.await, REVIEW);
        // An older worker's fact that cut a check's name may name another check.
        let long = "x".repeat(MAX_NAME);
        let cut = offered_for(
            |g| Observed::ci_fix(&long, LOG, &g.fix, &[]),
            |github, fix| github.ran(fix, &long, 1, "success"),
        );
        assert_eq!(cut.await, REVIEW);
    }

    #[tokio::test]
    async fn a_check_shown_as_a_ci_fixs_check_doesnt_stand_in_for_it() {
        let (failed, other) = ("test `linux`", "test 'linux'");
        assert_eq!(shown_name(failed), shown_name(other));
        let own = offered(failed, |github, fix| {
            github.ran(fix, failed, 1, "success");
            github.ran(fix, other, 2, "failure");
        });
        assert_eq!(own.await, BOTH);
        let missing = offered(failed, |github, fix| {
            github.ran(fix, other, 1, "success");
        });
        assert_eq!(missing.await, REVIEW);
        let status = offered(failed, |github, fix| github.status(fix, other, "success"));
        assert_eq!(status.await, REVIEW);
        // Nor do names that differ only past where a fact cuts them.
        let long = ["a", "b"].map(|end| format!("{} {end}", "x".repeat(MAX_NAME)));
        let cut = offered(&long[0], |github, fix| {
            github.ran(fix, &long[1], 1, "success");
        });
        assert_eq!(cut.await, REVIEW);
        // An older worker's fact only shows the name, which can be either's.
        let old = offered_for(
            |g| Observed::ci_fix(&shown_name(failed), LOG, &g.fix, &[]),
            |github, fix| github.ran(fix, other, 1, "success"),
        );
        assert_eq!(old.await, REVIEW);
    }

    #[tokio::test]
    async fn the_merge_of_a_ci_fixs_published_merge_counts_but_not_one_of_later_work_on_it() {
        let (ci, none): (&[&str], &[&str]) = (&["ci-1"], &[]);
        for (later, on_published, on_merged, expected) in [
            (false, None, "success", ci),
            (false, Some("success"), "success", ci),
            (false, Some("success"), "failure", none),
            (false, Some("failure"), "success", none),
            (true, None, "success", none),
            (true, Some("success"), "failure", ci),
        ] {
            let mut g = gathering().await;
            let (dir, base) = (g.repo.path.clone(), g.merged.clone());
            let tree = run_git(&dir, &["rev-parse", "HEAD^{tree}"]).await;
            let commit = async |parents: &[&str], message: &str| {
                let mut args = vec!["commit-tree", &tree, "-m", message];
                for parent in parents {
                    args.extend(["-p", parent]);
                }
                run_git(&dir, &args).await
            };
            let fix = commit(&[&base], "Fix").await;
            let published = commit(&[&fix, &base], "Merge the base").await;
            let work = commit(&[&published], "Later work").await;
            let head = if later { &work } else { &published };
            g.merged = commit(&[&base, head], "Merge the pull request").await;
            g.fix = fix.clone();
            let fact = fact(&g, &["test"], Some(&published));
            told(&g.trace, "ship", Some(12), fact);
            let github = github("MERGED", &g.merged);
            let (of_base, of_fix, of_published) = ([&*base], [&*fix, &*base], [&*published]);
            let mut commits: Vec<(&str, &[&str])> = vec![(&fix, &of_base), (&published, &of_fix)];
            if later {
                commits.push((&work, &of_published));
            }
            github.commits(12, &commits);
            if let Some(conclusion) = on_published {
                github.ran(&published, "test", 1, conclusion);
            }
            github.ran(&g.merged, "test", 2, on_merged);
            let (offered, notices) = gathered(&g, &github).await;
            assert_eq!(offered, expected, "{later} {on_published:?} {on_merged}");
            assert!(notices.is_empty(), "{notices:?}");
        }
    }

    #[tokio::test]
    async fn a_check_named_as_a_ci_fixs_checks_joined_doesnt_stand_in_for_them() {
        let named = ["test (linux, stable)", "lint"];
        let joined = named.join(", ");
        let collides = offered_for(
            |g| fact(g, &named, None),
            |github, fix| {
                github.ran(fix, named[0], 1, "failure");
                github.ran(fix, &joined, 1, "success");
            },
        );
        assert_eq!(collides.await, REVIEW);
        // An older worker's fact only joins the names.
        let old = offered_for(
            |g| Observed::ci_fix(&joined, LOG, &g.fix, &[]),
            |github, fix| {
                for name in [named[0], named[1], &joined] {
                    github.ran(fix, name, 1, "success");
                }
            },
        );
        assert_eq!(old.await, REVIEW);
        // Nor do the checks a fact could keep stand in for too many.
        let many = vec!["test"; super::super::MAX_CHECKS + 1];
        let many = offered_for(
            |g| fact(g, &many, None),
            |github, fix| github.ran(fix, "test", 1, "success"),
        );
        assert_eq!(many.await, REVIEW);
    }

    #[tokio::test]
    async fn a_later_merge_into_the_fix_doesnt_prove_a_ci_fix_that_published_another_or_none() {
        let later = "e5".repeat(20);
        for published in [Some(merge()), None] {
            let offered = offered_for(
                |g| fact(g, &["test"], published.as_deref()),
                |github, fix| {
                    // It merges review work, which repairs the check, into the fix.
                    let mut commits: Vec<(&str, &[&str])> = Vec::new();
                    let (base, review) = ([fix, "a1"], [fix, "a2"]);
                    if let Some(published) = &published {
                        commits.push((published, &base));
                    }
                    commits.push((&later, &review));
                    github.commits(12, &commits);
                    github.ran(&later, "test", 1, "success");
                },
            );
            assert_eq!(offered.await, REVIEW, "{published:?}");
        }
    }

    #[tokio::test]
    async fn a_ci_fix_whose_check_run_can_have_been_updated_in_place_is_not_offered() {
        // GitHub keeps only that it passed, whether it failed first or not. A workflow's own
        // check run, which isn't a job's, can be updated too.
        for app in ["acme-ci", "github-actions"] {
            for conclusions in [["failure", "success"].as_slice(), ["success"].as_slice()] {
                let offered = offered("test", |github, fix| {
                    github.updated(fix, app, "test", conclusions);
                });
                assert_eq!(offered.await, REVIEW, "{app} {conclusions:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_ci_fix_is_offered_only_when_its_commit_status_shows_the_first_run_passed() {
        for (states, expected) in [
            ("success", BOTH.as_slice()),
            // The run that failed started only after the first one passed.
            ("pending success pending failure", BOTH.as_slice()),
            // Run A starts, run B starts and passes, then A fails, or never ends.
            ("pending pending success failure", REVIEW.as_slice()),
            ("pending pending success", REVIEW.as_slice()),
            // Nothing says when the run that failed started.
            ("pending success failure", REVIEW.as_slice()),
            ("success failure", REVIEW.as_slice()),
        ] {
            let offered = offered("ci/build", |github, fix| {
                for state in states.split(' ') {
                    github.status(fix, "ci/build", state);
                }
            });
            assert_eq!(offered.await, expected, "{states}");
        }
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
    async fn an_older_workers_ci_fix_fact_without_check_digests_loads_and_is_not_offered() {
        let other = "unit tests";
        // Each is shown as `other` once cleaned, and so is `other` itself.
        for failed in ["unit  tests", " unit tests", "unit tests ", other] {
            let g = gathering().await;
            let old = json!({ "kind": "ci_fix", "check": failed, "commit": g.fix });
            let old: Observed = serde_json::from_value(old).unwrap();
            told(&g.trace, "ship", Some(12), old);
            review(&g);
            let run = merged_run(&g.plan, &"b".repeat(40));
            let kept = merged_pulls(&g.plan, &run, &g.trace);
            assert_eq!(kept[0].rounds[0].fact.check, other, "{failed:?}");
            let github = github("MERGED", &g.merged);
            github.ran(&g.fix, other, 1, "success");
            let (offered, notices) = gathered(&g, &github).await;
            assert_eq!(offered, REVIEW, "{failed:?}");
            assert!(notices.is_empty(), "{notices:?}");
        }
        // The digests tell such names apart.
        let failed = "unit  tests";
        for (ran, expected) in [(failed, BOTH.as_slice()), (other, REVIEW.as_slice())] {
            let offered = offered(failed, |github, fix| github.ran(fix, ran, 1, "success"));
            assert_eq!(offered.await, expected, "{ran:?}");
        }
    }

    #[tokio::test]
    async fn an_old_ci_fix_fact_without_its_commit_loads_and_is_not_offered() {
        let g = gathering().await;
        let old = json!({ "kind": "ci_fix", "check": "test", "error": "it failed" });
        let old: Observed = serde_json::from_value(old).unwrap();
        let old = old.of_checks(&[sha256_hex(b"test")]);
        told(&g.trace, "ship", Some(12), old);
        review(&g);
        let github = github("MERGED", &g.merged);
        github.ran(&g.fix, "test", 1, "success");
        let (offered, notices) = gathered(&g, &github).await;
        assert_eq!(offered, REVIEW);
        assert!(notices.is_empty(), "{notices:?}");
    }
}
