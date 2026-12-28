//! Whether a failed GitHub Actions job failed in its setup (#4364): its first failed step is an
//! action that sets the job up (`taiki-e/install-action`, `actions/checkout`…), before any step
//! that could be a build or a test. No change of the code's fixes that, so the job is re-run
//! once, as one that failed for GitHub's reasons (#1267).
//!
//! GitHub's job data names each step but not its `uses:`. An action step without a `name:` is
//! `Run owner/action@ref`; a step named otherwise could be anything, so it counts as a build
//! or a test.

use anyhow::Result;
use serde_json::Value;

use crate::github::{Repeat, retry_transient};
use crate::tracker::GhApi;

/// Words in an action's name that say it sets a job up.
const SETUP_WORDS: &[&str] = &[
    "auth",
    "cache",
    "checkout",
    "configure",
    "credentials",
    "download",
    "install",
    "installer",
    "login",
    "setup",
    "toolchain",
];

/// Words in an action's name that say it also runs the code, or can: `acme/setup-and-test`,
/// `gradle/actions/setup-gradle` with its `arguments:`, `coactions/setup-xvfb` with its `run:`.
const WORK_WORDS: &[&str] = &[
    "bench", "build", "builds", "check", "checks", "compile", "coverage", "e2e", "gradle", "lint",
    "maven", "run", "spec", "test", "testing", "tests", "verify", "xvfb",
];

/// The setup step failed job `job` of `slug` failed in, as the reason of a re-run gives it.
/// None when it failed in another step, or when GitHub lists no steps; an error when they
/// couldn't be read, which says nothing of the failure.
pub(super) async fn read(api: &GhApi, slug: &str, job: &str) -> Result<Option<String>> {
    let endpoint = format!("repos/{slug}/actions/jobs/{job}");
    let found = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None)).await?;
    Ok(found["steps"]
        .as_array()
        .and_then(|steps| failed_setup(steps)))
}

fn failed_setup(steps: &[Value]) -> Option<String> {
    for step in steps {
        let name = step["name"].as_str().unwrap_or_default().trim();
        match step["conclusion"].as_str() {
            Some("skipped") => {}
            Some("failure" | "timed_out") => {
                let action = setup_action(name)?;
                let action = crate::redact::redact(action).0;
                return Some(format!("setup step {action} failed"));
            }
            _ if runners_own(name) || setup_action(name).is_some() => {}
            _ => return None,
        }
    }
    None
}

/// Whether step `name` is one the runner adds before the job's own.
fn runners_own(name: &str) -> bool {
    matches!(
        name,
        "Set up job" | "Set up runner" | "Initialize containers"
    ) || name.starts_with("Pre Run ")
}

/// The action step `name` runs (`owner/action@ref`), if its name says it only sets a job up.
fn setup_action(name: &str) -> Option<&str> {
    let action = name.strip_prefix("Run ")?;
    let (path, version) = action.split_once('@')?;
    let plain = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    };
    let (owner, repo) = path.split_once('/')?;
    if !plain(owner) || owner.starts_with('.') || !plain(repo) || !plain(version) {
        return None;
    }
    let repo = repo.to_ascii_lowercase();
    let has = |signs: &[&str]| {
        repo.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| signs.contains(&word))
    };
    (has(SETUP_WORDS) && !has(WORK_WORDS)).then_some(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn failed(steps: &[(&str, &str)]) -> Option<String> {
        let steps: Vec<Value> = steps
            .iter()
            .map(|(name, conclusion)| json!({"name": name, "conclusion": conclusion}))
            .collect();
        failed_setup(&steps)
    }

    #[test]
    fn a_job_whose_first_failed_step_is_a_setup_action_before_any_other_work_failed_in_setup() {
        let install = "Run taiki-e/install-action@v2";
        let why = Some("setup step taiki-e/install-action@v2 failed".to_owned());
        let before = [
            ("Set up job", "success"),
            ("Pre Run actions/checkout@v7", "success"),
            ("Run actions/checkout@v7", "success"),
            ("Run dtolnay/rust-toolchain@stable", "success"),
            ("Run Swatinem/rust-cache@v2", "success"),
            ("Restore the test times", "skipped"),
        ];
        let after = [
            ("Tests", "skipped"),
            ("Upload the results", "failure"),
            ("Complete job", "success"),
        ];
        let with = |step| [&before[..], &[step], &after[..]].concat();
        assert_eq!(failed(&with((install, "failure"))), why);
        assert_eq!(failed(&with((install, "timed_out"))), why);
        for action in [
            "actions/cache/restore@v5",
            "actions/setup-node@0a44ba7841725637a19e28fa30b79a866c81b0a6",
            "docker/login-action@v3",
        ] {
            let step = format!("Run {action}");
            assert_eq!(
                failed(&[("Set up job", "success"), (&step, "failure")]),
                Some(format!("setup step {action} failed"))
            );
        }
    }

    #[test]
    fn a_job_that_failed_in_other_work_or_after_it_did_not_fail_in_setup() {
        let install = ("Run taiki-e/install-action@v2", "failure");
        // Steps that ran before it and could be a build or a test.
        for before in [
            "Run cargo test --locked",
            "Tests",
            "Build the Linux tests once",
            "Run docker/build-push-action@v6",
            "Run acme/setup-and-test@v1",
            "Run gradle/actions/setup-gradle@v3",
            "Run ./.github/actions/setup",
        ] {
            assert_eq!(failed(&[(before, "success"), install]), None, "{before}");
        }
        // Failed steps that aren't an action's, or don't show that it sets the job up.
        for step in [
            "Set up job",
            "Install the tools",
            "Run cargo install cargo-nextest@0.9",
            "Run ./setup/tool@v1",
            "Run dorny/paths-filter@v3",
            "Run setup-owner/action@v1",
            "Run acme/setup-and-test@v1",
            "Run burrunan/gradle-cache-action@v3",
            "Run coactions/setup-xvfb@v1",
            "Run gradle/actions/setup-gradle@v3",
        ] {
            assert_eq!(failed(&[(step, "failure"), install]), None, "{step}");
        }
        assert_eq!(failed(&[("Run actions/checkout@v7", "success")]), None);
        assert_eq!(failed(&[]), None);
    }
}
