//! Whether CI started on a pull request's head, as the head's check suites say (#1367), and
//! GitHub Actions as GitHub's status page reports it. A workflow run that fails to start
//! (GitHub's `startup_failure`) leaves a check suite without check runs: the head's
//! `statusCheckRollup` is empty, as it is before CI starts, so the pull request step and
//! the boss's watch both read the head's check suites here to tell the two apart.

use super::*;

/// How long after a step first sees a head without any GitHub Actions check suite on it,
/// in a repository with workflows, it says CI didn't start there.
pub const CI_START_WAIT: Duration = Duration::from_secs(10 * 60);

/// GitHub's status page, as JSON: its components and its open incidents.
const STATUS_PAGE: &str = "https://www.githubstatus.com/api/v2/summary.json";

/// What GitHub calls a workflow run that ended before any of its jobs started.
const STARTUP_FAILURE: &str = "startup_failure";

/// CI that didn't start on a pull request's head (see
/// [`GithubCredentials::ci_not_started`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiNotStarted {
    /// The head, a full commit ID.
    pub head: String,
    pub why: NotStartedWhy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStartedWhy {
    /// A workflow's run on the head ended in `startup_failure`: the workflow's name and a
    /// link to the run, when GitHub gave them.
    StartupFailure {
        workflow: Option<String>,
        url: Option<String>,
    },
    /// No GitHub Actions check suite appeared on the head in `waited` (at least the wait
    /// for one), though the repository has workflows.
    NoSuite { waited: Duration },
    /// Azure Pipelines build validations of an Azure Repos pull request didn't run on the
    /// head (#1396, part 3): each one, and why.
    BuildValidation {
        builds: Vec<crate::azure_repos::StalledBuild>,
    },
}

impl CiNotStarted {
    /// In words, for the step's card and the feed: which workflow, which commit, and a link
    /// to the run.
    pub fn describe(&self) -> String {
        let short: String = self.head.chars().take(7).collect();
        match &self.why {
            NotStartedWhy::StartupFailure { workflow, url } => {
                let run = workflow.as_deref().map_or_else(
                    || "a workflow run".to_owned(),
                    |name| format!("the `{name}` workflow's run"),
                );
                let link = url.as_deref().map(|url| format!(" ({url})"));
                format!(
                    "CI didn't start on `{short}`: {run} ended in {STARTUP_FAILURE}{}",
                    link.unwrap_or_default()
                )
            }
            NotStartedWhy::NoSuite { waited } => format!(
                "CI didn't start on `{short}`: no GitHub Actions workflow run appeared on it in {}",
                crate::pulls::duration_words(*waited)
            ),
            NotStartedWhy::BuildValidation { builds } => {
                let named: Vec<String> = builds
                    .iter()
                    .map(|build| format!("`{}` ({})", build.name, build.why))
                    .collect();
                format!(
                    "CI didn't start on `{short}`: Azure Pipelines didn't run its build \
                     validation {}",
                    named.join(", ")
                )
            }
        }
    }
}

/// GitHub Actions as GitHub's status page reports it (see [`actions_status`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionsStatus {
    /// The Actions component's state, in the page's words with spaces ("operational",
    /// "partial outage").
    pub state: String,
    /// An open incident that names Actions: its name and, when the page gives one, its link.
    pub incident: Option<String>,
}

impl ActionsStatus {
    /// Actions is operational, with no open incident.
    pub fn operational(&self) -> bool {
        self.state == "operational" && self.incident.is_none()
    }
}

/// GitHub Actions as GitHub's status page summary (`summary`, its JSON) reports it.
fn actions_status_from(summary: &serde_json::Value) -> Result<ActionsStatus> {
    let actions = summary["components"]
        .as_array()
        .context("GitHub's status page didn't list its components")?
        .iter()
        .find(|component| component["name"].as_str() == Some("Actions"))
        .context("GitHub's status page didn't list Actions")?;
    let state = actions["status"]
        .as_str()
        .context("GitHub's status page didn't say how Actions is")?
        .replace('_', " ");
    let names_actions = |incident: &serde_json::Value| {
        incident["name"]
            .as_str()
            .is_some_and(|name| name.contains("Actions"))
            || incident["components"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|component| component["name"].as_str() == Some("Actions"))
    };
    let incident = summary["incidents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|incident| {
            !matches!(
                incident["status"].as_str(),
                Some("resolved" | "postmortem" | "completed")
            )
        })
        .find(|incident| names_actions(incident))
        .map(|incident| {
            let name = plain(incident["name"].as_str().unwrap_or("an incident"));
            match incident["shortlink"]
                .as_str()
                .filter(|link| link.starts_with("https://") && !link.contains(char::is_whitespace))
            {
                Some(link) => format!("{name} ({link})"),
                None => name,
            }
        });
    Ok(ActionsStatus {
        state: plain(&state),
        incident,
    })
}

/// GitHub Actions as GitHub's status page reports it for `host`; none for a host whose
/// status page Proofkin doesn't read (GitHub Enterprise Server's are its own).
pub async fn actions_status(host: &str) -> Result<Option<ActionsStatus>> {
    if !host.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) {
        return Ok(None);
    }
    let http = crate::workiq::client::http_client(Duration::from_secs(20))?;
    let answer = http
        .get(STATUS_PAGE)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| anyhow::anyhow!("{}", error.without_url()))
        .context("asking GitHub's status page")?
        .bytes()
        .await
        .context("reading GitHub's status page")?;
    let summary: serde_json::Value =
        serde_json::from_slice(&answer).context("reading GitHub's status page")?;
    actions_status_from(&summary).map(Some)
}

/// `text` from GitHub on one line, without control characters, at most 200 characters.
fn plain(text: &str) -> String {
    text.replace(char::is_control, " ")
        .trim()
        .chars()
        .take(200)
        .collect()
}

impl GithubCredentials {
    /// Whether CI didn't start on `head` of repository `slug`, a head without CI checks that
    /// whoever asks first saw `waited` ago: a GitHub Actions check suite on it ended in
    /// `startup_failure`, or, after `wait`, none appeared though the repository has
    /// workflows. The pull request step and the boss's watch both ask this, so they agree.
    pub(crate) async fn ci_not_started(
        &self,
        slug: &str,
        head: &str,
        waited: Duration,
        wait: Duration,
    ) -> Result<Option<CiNotStarted>> {
        if !full_commit_id(head) {
            bail!("GitHub didn't report a full head commit ID");
        }
        let api = GhApi::new(self.clone());
        let answer = api
            .rest(
                "GET",
                &format!("repos/{slug}/commits/{head}/check-suites"),
                None,
            )
            .await
            .context("reading the head's check suites")?;
        let suites = answer["check_suites"]
            .as_array()
            .context("GitHub didn't list the head's check suites")?;
        let actions: Vec<&serde_json::Value> = suites
            .iter()
            .filter(|suite| suite["app"]["slug"].as_str() == Some("github-actions"))
            .collect();
        let failed = actions
            .iter()
            .find(|suite| suite["conclusion"].as_str() == Some(STARTUP_FAILURE));
        if let Some(suite) = failed {
            // A token that may read checks but not Actions (actions:read) still says CI
            // didn't start, without the workflow's name and the run's link.
            let (workflow, url) = match suite["id"].as_u64() {
                Some(id) => self.suite_run(&api, slug, id).await.unwrap_or((None, None)),
                None => (None, None),
            };
            return Ok(Some(CiNotStarted {
                head: head.to_owned(),
                why: NotStartedWhy::StartupFailure { workflow, url },
            }));
        }
        if !actions.is_empty() || waited < wait || self.workflow_files(slug).await?.is_empty() {
            return Ok(None);
        }
        Ok(Some(CiNotStarted {
            head: head.to_owned(),
            why: NotStartedWhy::NoSuite { waited: wait },
        }))
    }

    /// The name of the workflow whose run is check suite `suite`, and a link to the run.
    async fn suite_run(
        &self,
        api: &GhApi,
        slug: &str,
        suite: u64,
    ) -> Result<(Option<String>, Option<String>)> {
        let answer = api
            .rest(
                "GET",
                &format!("repos/{slug}/actions/runs?check_suite_id={suite}&per_page=1"),
                None,
            )
            .await
            .context("reading the workflow run that didn't start")?;
        let run = &answer["workflow_runs"][0];
        let workflow = run["name"]
            .as_str()
            .map(plain)
            .map(|name| name.replace('`', "'"))
            .filter(|name| !name.is_empty());
        let runs = format!("https://{}/{slug}/actions/runs/", self.host);
        let url = run["html_url"]
            .as_str()
            .filter(|url| {
                url.strip_prefix(&runs)
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            })
            .map(str::to_owned);
        Ok((workflow, url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_status_page_says_whether_actions_is_operational_and_names_its_open_incident() {
        let page = |state: &str, incidents: serde_json::Value| {
            json!({
                "components": [
                    {"name": "Git Operations", "status": "operational"},
                    {"name": "Actions", "status": state},
                ],
                "incidents": incidents,
            })
        };
        let calm = actions_status_from(&page("operational", json!([]))).unwrap();
        assert!(calm.operational());
        assert_eq!(calm.incident, None);

        let link = ["https:", "", "stspg.io", "abc"].join("/");
        let open = json!([
            {"name": "Disruption with Pages", "status": "investigating",
             "components": [{"name": "Pages"}]},
            {"name": "Disruption with GitHub Actions", "status": "investigating",
             "shortlink": link, "components": []},
        ]);
        let incident = actions_status_from(&page("operational", open)).unwrap();
        assert!(!incident.operational());
        assert_eq!(
            incident.incident.as_deref(),
            Some(format!("Disruption with GitHub Actions ({link})").as_str())
        );

        let resolved = json!([{"name": "Actions slow", "status": "resolved",
            "components": [{"name": "Actions"}]}]);
        let outage = actions_status_from(&page("partial_outage", resolved)).unwrap();
        assert!(!outage.operational());
        assert_eq!(outage.state, "partial outage");
        assert_eq!(outage.incident, None);

        assert!(actions_status_from(&json!({"components": []})).is_err());
    }
}
