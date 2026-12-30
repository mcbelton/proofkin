//! Closing the pull requests a plan supersedes (`supersedes:`, #2529) once its own pull request
//! merges: the boss comments on each one still open, naming the pull request that replaced it,
//! and closes it, but for a Dependabot or Renovate one, which its bot closes itself. Those
//! already merged or closed stay as they are.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;

use super::NamedIssue;
use crate::github::GithubCredentials;
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoHost;

/// A pull request as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Its node ID, which comments and closing go by.
    pub id: String,
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub branch: String,
    /// Opened from a fork.
    pub cross: bool,
    /// Its author's login (`dependabot`, or `dependabot[bot]` as REST says it).
    pub author: String,
}

/// The dependency bot that opened a pull request by `author`, if one did: it closes its own
/// once what it updates is on the base branch, and one closed for it is taken as the update
/// declined, so the boss only comments on it.
pub(crate) fn bot(author: &str) -> Option<&'static str> {
    let login = author.trim_end_matches("[bot]");
    [("dependabot", "Dependabot"), ("renovate", "Renovate")]
        .into_iter()
        .find(|(name, _)| login.eq_ignore_ascii_case(name))
        .map(|(_, bot)| bot)
}

/// The repository host the pull requests are on (GitHub; a fake in tests).
#[async_trait]
pub(crate) trait PullHost: Send + Sync {
    async fn pull(&self, slug: &str, number: u64) -> Result<Seen>;
    async fn comment(&self, id: &str, body: &str) -> Result<()>;
    async fn close(&self, id: &str) -> Result<()>;
}

#[async_trait]
impl PullHost for GithubCredentials {
    async fn pull(&self, slug: &str, number: u64) -> Result<Seen> {
        let data = crate::pulls::reviews::confirmed(self.pull_request_state(slug, number).await?)?;
        let pull = &data["repository"]["pullRequest"];
        if pull.is_null() {
            bail!("{slug} has no pull request #{number}");
        }
        Ok(Seen {
            id: pull["id"]
                .as_str()
                .context("GitHub didn't say the pull request's ID")?
                .to_owned(),
            state: pull["state"].as_str().unwrap_or_default().to_owned(),
            branch: pull["headRefName"].as_str().unwrap_or_default().to_owned(),
            cross: pull["isCrossRepository"].as_bool().unwrap_or(true),
            author: pull["author"]["login"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        })
    }

    async fn comment(&self, id: &str, body: &str) -> Result<()> {
        self.comment_on_pull_request(id, body).await
    }

    async fn close(&self, id: &str) -> Result<()> {
        self.close_pull_request(id).await
    }
}

/// The plan's own pull request, merged: where it is, and the branch its step pushed, when
/// the boss knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merged {
    pub host: String,
    pub slug: String,
    pub number: u64,
    pub branch: Option<String>,
}

impl Merged {
    /// The pull request a step followed, merged and on GitHub, else none: on Azure Repos `#N`
    /// names a work item, and the boss closes only GitHub's pull requests.
    pub(crate) fn of(pull: &PullRef, branch: Option<&str>) -> Option<Self> {
        let (host, slug) = pull.repository()?;
        (RepoHost::of_host(&host) == RepoHost::Github).then(|| Self {
            host,
            slug,
            number: pull.number,
            branch: branch.map(str::to_owned),
        })
    }

    fn url(&self) -> String {
        format!("https://{}/{}/pull/{}", self.host, self.slug, self.number)
    }
}

/// The pull requests in `merged`'s repository that `superseded` names, in order and once each,
/// without `merged` itself: a bare `#N`, or `owner/repo#N` of that repository.
pub(crate) fn in_repository(superseded: &[NamedIssue], merged: &Merged) -> Vec<u64> {
    let mut numbers = Vec::new();
    for pull in superseded {
        let same = pull
            .repo()
            .is_none_or(|repo| repo.eq_ignore_ascii_case(&merged.slug));
        if same && pull.number() != merged.number && !numbers.contains(&pull.number()) {
            numbers.push(pull.number());
        }
    }
    numbers
}

/// Closes the pull requests numbered `numbers` in `merged`'s repository that are still open,
/// once GitHub reports `merged` merged from its step's branch, each with a comment that names
/// it. It leaves those already merged or closed as they are, and closes none whose comment
/// failed. A dependency bot's ([`bot`]) it only comments on: the bot closes it itself. Returns
/// what it did, a line for each.
pub(crate) async fn close(host: &dyn PullHost, merged: &Merged, numbers: &[u64]) -> Vec<String> {
    if numbers.is_empty() {
        return Vec::new();
    }
    let ours = format!("{}#{}", merged.slug, merged.number);
    match host.pull(&merged.slug, merged.number).await {
        Ok(seen) if seen.state != "MERGED" => {
            return vec![format!(
                "{ours} isn't merged: closed no pull request it supersedes"
            )];
        }
        Ok(seen)
            if merged
                .branch
                .as_deref()
                .is_some_and(|branch| seen.branch != branch || seen.cross) =>
        {
            return vec![format!(
                "{ours} isn't from its step's branch: closed no pull request it supersedes"
            )];
        }
        Ok(_) => {}
        Err(e) => {
            return vec![format!(
                "couldn't check {ours}: closed no pull request it supersedes ({e:#})"
            )];
        }
    }
    let body = format!(
        "Superseded by #{}, which merged: {}\n\nClosed by Proofkin, whose plan said that pull \
         request supersedes this one.",
        merged.number,
        merged.url()
    );
    let mut said = Vec::new();
    for &number in numbers {
        let them = format!("{}#{number}", merged.slug);
        let line = match host.pull(&merged.slug, number).await {
            Ok(seen) if seen.state == "OPEN" => match bot(&seen.author) {
                Some(bot) => {
                    let body = format!(
                        "Superseded by #{}, which merged: {}\n\n{bot} closes this pull request \
                         itself once its update is on the base branch, so Proofkin leaves it \
                         open.",
                        merged.number,
                        merged.url()
                    );
                    match host.comment(&seen.id, &body).await {
                        Ok(()) => format!(
                            "commented on {them}, superseded by {ours}; {bot} closes it itself"
                        ),
                        Err(e) => format!("couldn't comment on {them}: {e:#}"),
                    }
                }
                None => match host.comment(&seen.id, &body).await {
                    Ok(()) => match host.close(&seen.id).await {
                        Ok(()) => format!("closed {them}, superseded by {ours}"),
                        Err(e) => format!("couldn't close {them}: {e:#}"),
                    },
                    Err(e) => format!("left {them} open: couldn't comment on it ({e:#})"),
                },
            },
            Ok(seen) => format!(
                "left {them} as it is: already {}",
                seen.state.to_ascii_lowercase()
            ),
            Err(e) => format!("couldn't check {them}: {e:#}"),
        };
        said.push(line);
    }
    said
}

/// [`close`] with the account the owner's profile uses for `merged`'s repository.
pub(crate) async fn close_for(
    profile: &crate::profile::Profile,
    merged: &Merged,
    numbers: &[u64],
) -> Vec<String> {
    let cli = crate::repo_account::Cli::gh();
    let account =
        match crate::repo_account::github_for(profile, &merged.host, &merged.slug, &cli).await {
            Ok(creds) => creds.with_token().await,
            Err(e) => Err(e),
        };
    match account {
        Ok(creds) => close(&creds, merged, numbers).await,
        Err(e) => vec![format!(
            "couldn't reach {}: closed no pull request it supersedes ({e:#})",
            merged.slug
        )],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Fake {
        pulls: HashMap<u64, Seen>,
        failing_comments: Vec<String>,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn with(mut self, number: u64, state: &str, branch: &str) -> Self {
            let seen = Seen {
                id: format!("PR_{number}"),
                state: state.to_owned(),
                branch: branch.to_owned(),
                cross: false,
                author: "alice".to_owned(),
            };
            self.pulls.insert(number, seen);
            self
        }

        fn by(mut self, number: u64, author: &str) -> Self {
            self.pulls.get_mut(&number).unwrap().author = author.to_owned();
            self
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl PullHost for Fake {
        async fn pull(&self, slug: &str, number: u64) -> Result<Seen> {
            assert_eq!(slug, "octo/app");
            self.pulls
                .get(&number)
                .cloned()
                .with_context(|| format!("no pull request #{number}"))
        }

        async fn comment(&self, id: &str, body: &str) -> Result<()> {
            if self.failing_comments.iter().any(|failing| failing == id) {
                bail!("GitHub is down");
            }
            self.calls
                .lock()
                .unwrap()
                .push(format!("comment {id}: {body}"));
            Ok(())
        }

        async fn close(&self, id: &str) -> Result<()> {
            self.calls.lock().unwrap().push(format!("close {id}"));
            Ok(())
        }
    }

    fn merged() -> Merged {
        Merged {
            host: "github.com".into(),
            slug: "octo/app".into(),
            number: 30,
            branch: Some("p2p/boss/7".into()),
        }
    }

    #[tokio::test]
    async fn a_merged_pull_request_closes_the_open_ones_it_supersedes_and_leaves_the_rest() {
        let host = Fake::default()
            .with(30, "MERGED", "p2p/boss/7")
            .with(11, "OPEN", "dependabot/x")
            .with(12, "MERGED", "old")
            .with(13, "CLOSED", "older")
            .with(14, "OPEN", "renovate/y");
        let said = close(&host, &merged(), &[11, 12, 13, 14, 15]).await;
        assert_eq!(
            said,
            [
                "closed octo/app#11, superseded by octo/app#30",
                "left octo/app#12 as it is: already merged",
                "left octo/app#13 as it is: already closed",
                "closed octo/app#14, superseded by octo/app#30",
                "couldn't check octo/app#15: no pull request #15",
            ]
        );
        let comment = "Superseded by #30, which merged: https://github.com/octo/app/pull/30";
        let calls = host.calls();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(calls[0].starts_with(&format!("comment PR_11: {comment}")));
        assert_eq!(calls[1], "close PR_11");
        assert!(calls[2].starts_with(&format!("comment PR_14: {comment}")));
        assert_eq!(calls[3], "close PR_14");
    }

    /// #2529: Dependabot and Renovate close their own pull requests once the update is on the
    /// base branch, and take one closed for them as the update declined: the boss only comments
    /// on theirs, and closes a person's.
    #[tokio::test]
    async fn a_dependency_bots_superseded_pull_request_gets_a_comment_and_isnt_closed() {
        let host = Fake::default()
            .with(30, "MERGED", "p2p/boss/7")
            .with(11, "OPEN", "dependabot/cargo/lopdf-0.42")
            .by(11, "dependabot")
            .with(12, "OPEN", "renovate/cross-spawn")
            .by(12, "renovate[bot]")
            .with(13, "OPEN", "fix-lopdf");
        let said = close(&host, &merged(), &[11, 12, 13]).await;
        assert_eq!(
            said,
            [
                "commented on octo/app#11, superseded by octo/app#30; Dependabot closes it itself",
                "commented on octo/app#12, superseded by octo/app#30; Renovate closes it itself",
                "closed octo/app#13, superseded by octo/app#30",
            ]
        );
        let calls = host.calls();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(calls[0].starts_with("comment PR_11: Superseded by #30, which merged"));
        assert!(calls[0].ends_with(
            "Dependabot closes this pull request itself once its update is on the base branch, \
             so Proofkin leaves it open."
        ));
        assert!(calls[1].starts_with("comment PR_12: Superseded by #30"));
        assert!(calls[2].starts_with("comment PR_13: Superseded by #30"));
        assert_eq!(calls[3], "close PR_13");
    }

    #[tokio::test]
    async fn nothing_is_closed_unless_github_reports_the_plans_pull_request_merged_from_its_branch()
    {
        for (state, branch) in [("OPEN", "p2p/boss/7"), ("MERGED", "someone/else")] {
            let host = Fake::default()
                .with(30, state, branch)
                .with(11, "OPEN", "dependabot/x");
            let said = close(&host, &merged(), &[11]).await;
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(said[0].contains("closed no pull request"), "{said:?}");
            assert!(host.calls().is_empty(), "{:?}", host.calls());
        }
    }

    #[tokio::test]
    async fn a_superseded_pull_request_whose_comment_fails_stays_open() {
        let mut host =
            Fake::default()
                .with(30, "MERGED", "p2p/boss/7")
                .with(11, "OPEN", "dependabot/x");
        host.failing_comments.push("PR_11".into());
        let said = close(&host, &merged(), &[11]).await;
        assert_eq!(
            said,
            ["left octo/app#11 open: couldn't comment on it (GitHub is down)"]
        );
        assert!(host.calls().is_empty());
    }

    #[test]
    fn only_the_superseded_pull_requests_in_the_merged_ones_repository_are_closed() {
        let superseded: Vec<NamedIssue> = ["#11", "Octo/App#12", "other/lib#13", "#11", "#30"]
            .iter()
            .map(|text| NamedIssue::parse(text).unwrap())
            .collect();
        assert_eq!(in_repository(&superseded, &merged()), [11, 12]);
    }

    #[test]
    fn only_a_github_pull_request_can_close_the_ones_it_supersedes() {
        let github = PullRef {
            number: 30,
            url: "https://github.com/octo/app/pull/30".into(),
        };
        assert_eq!(Merged::of(&github, Some("p2p/boss/7")), Some(merged()));
        let azure = PullRef {
            number: 30,
            url: "https://dev.azure.com/org/proj/_git/app/pullrequest/30".into(),
        };
        assert_eq!(Merged::of(&azure, None), None);
    }
}
