//! GitHub Copilot's own review of a pull request, separate from the step's model tasks.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

use super::reviews::{Author, Page, confirmed};
use crate::Profile;
use crate::github::{GithubCredentials, Repo};
use crate::repo_account::Cli;
use crate::tracker::{Api, GhApi};

/// Kept across attempts of a step so it keeps waiting for a review it requested,
/// and a permanent refusal is not retried on later pushes of the same PR.
#[derive(Debug, Default, Deserialize, Serialize)]
pub enum CopilotReview {
    #[default]
    NotAsked,
    Pending {
        head: String,
        since: Option<i64>,
    },
    TryNextPush {
        head: String,
    },
    Unavailable,
}

impl CopilotReview {
    pub(crate) fn pending_at(&self, commit: &str) -> bool {
        matches!(self, Self::Pending { head, since: _ } if head == commit)
    }

    fn can_ask_at(&self, commit: &str) -> bool {
        match self {
            Self::Unavailable => false,
            Self::Pending { head, since: _ } | Self::TryNextPush { head } => head != commit,
            Self::NotAsked => true,
        }
    }
}

pub(super) async fn update(
    profile: &Profile,
    repo: &Repo,
    gh: &Cli,
    number: u64,
    pushed: Option<&str>,
    boss_asks: bool,
) -> Result<(CopilotReview, Option<String>)> {
    let key = format!("{}/{}/{}", repo.host, repo.slug, number).to_ascii_lowercase();
    let file = profile.dir.join("copilot-reviews").join(format!(
        "{}.json",
        crate::evidence::sha256_hex(key.as_bytes())
    ));
    let previous: CopilotReview = match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("reading the last Copilot request")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => CopilotReview::default(),
        Err(error) => return Err(error).context("reading the last Copilot request"),
    };
    // This profile's own switch covers every pull request it opens; its boss's covers those
    // of its plans, when the boss is its owner's own (#1282). It asks with its own account for
    // the repository (see [`crate::repo_account::github_for`]).
    let asks = profile.config.copilot_review || boss_asks;
    let Some(head) = pushed.filter(|head| asks && previous.can_ask_at(head)) else {
        return Ok((previous, None));
    };
    let start = Utc::now().timestamp();
    let pending = |since| CopilotReview::Pending {
        head: head.to_owned(),
        since,
    };
    let retry = || CopilotReview::TryNextPush {
        head: head.to_owned(),
    };
    let creds = crate::repo_account::github_for(profile, &repo.host, &repo.slug, gh).await?;
    let (review, notice) = match request(&creds, &repo.slug, number).await {
        Ok(200..=299) => (pending(Some(start)), None),
        Ok(409) => (pending(None), None),
        Ok(code @ (403 | 422)) => (
            CopilotReview::Unavailable,
            Some(format!(
                "GitHub refused Copilot code review (HTTP {code}); won't ask again for this pull request"
            )),
        ),
        Ok(code @ (429 | 503)) => (
            retry(),
            Some(format!(
                "Copilot code review is unavailable (HTTP {code}); will ask again at the next push if review rounds remain"
            )),
        ),
        Ok(code) => (
            retry(),
            Some(format!("couldn't ask Copilot to review (HTTP {code})")),
        ),
        Err(error) => (
            retry(),
            Some(format!("couldn't ask Copilot to review: {error:#}")),
        ),
    };
    let save = || -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&file)?;
        crate::store::write_atomic_private(&file, &serde_json::to_vec(&review)?)
    };
    let notice = match save() {
        Ok(()) => notice,
        Err(error) => Some(format!(
            "{}couldn't save the Copilot request: {error:#}",
            notice.map(|note| format!("{note}; ")).unwrap_or_default()
        )),
    };
    Ok((review, notice))
}

/// Asks GitHub's Copilot code review for pull request `number` of `slug` with `creds`'s
/// account; returns GitHub's HTTP status (2xx: asked; 409: already asked).
pub(crate) async fn request(creds: &GithubCredentials, slug: &str, number: u64) -> Result<u16> {
    let token = creds.token().await?;
    let mut cmd = Command::new(crate::github::gh_program());
    cmd.args([
        "api",
        "--include",
        "--method",
        "POST",
        "--hostname",
        &creds.host,
        &format!("repos/{slug}/pulls/{number}/copilot-code-review"),
    ])
    .stdin(Stdio::null())
    .kill_on_drop(true);
    for var in crate::profile::INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    cmd.envs([
        ("GH_TOKEN", token.as_str()),
        ("GH_HOST", creds.host.as_str()),
        ("GH_PROMPT_DISABLED", "1"),
    ]);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .context("GitHub didn't answer the Copilot review request")?
        .context("running the GitHub CLI (gh)")?;
    let http = String::from_utf8_lossy(&out.stdout);
    let mut status = http.lines().next().unwrap_or_default().split_whitespace();
    if status
        .next()
        .is_some_and(|version| version.starts_with("HTTP/"))
        && let Some(code) = status.next().and_then(|code| code.parse().ok())
    {
        return Ok(code);
    }
    if out.status.success() {
        return Ok(200);
    }
    let error = String::from_utf8_lossy(&out.stderr);
    if let Some(code) = error.lines().find_map(|line| {
        let (_, code) = line.trim_end().strip_suffix(')')?.rsplit_once("(HTTP ")?;
        code.parse().ok()
    }) {
        return Ok(code);
    }
    bail!(
        "the GitHub CLI failed to request a Copilot review: {}",
        error.trim()
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Submitted {
    author: Option<Author>,
    commit: Option<Commit>,
    submitted_at: Option<String>,
}

#[derive(Deserialize)]
struct Commit {
    oid: String,
}

pub(super) async fn submitted(api: &GhApi, id: &str, review: &CopilotReview) -> Result<bool> {
    let CopilotReview::Pending { head, since } = review else {
        return Ok(false);
    };
    let mut before = None;
    loop {
        let data = confirmed(
            api.graphql(
                "query CopilotReviews($id: ID!, $before: String) {
                node(id: $id) { ... on PullRequest {
                    reviews(last: 50, before: $before) {
                        pageInfo { hasNextPage: hasPreviousPage endCursor: startCursor }
                        nodes { author { login __typename } commit { oid } submittedAt }
                    }
                } }
            }",
                json!({ "id": id, "before": before }),
            )
            .await?,
        )?;
        let reviews = Page::<Submitted>::deserialize(&data["node"]["reviews"])
            .context("reading the pull request's Copilot reviews")?;
        if reviews.nodes.iter().any(|review| {
            review.author.as_ref().is_some_and(Author::copilot)
                && review
                    .commit
                    .as_ref()
                    .is_some_and(|commit| &commit.oid == head)
                && review
                    .submitted_at
                    .as_deref()
                    .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                    .is_some_and(|at| since.is_none_or(|since| at.timestamp() >= since))
        }) {
            return Ok(true);
        }
        before = reviews.page_info.next(before.as_deref())?;
        if before.is_none() {
            return Ok(false);
        }
    }
}
