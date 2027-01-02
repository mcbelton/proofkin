//! Whether a plan's pull request makes a repository skill too large to use (#5014): one that
//! fits at the pull request's head can go over the limit once merged, as its base grew too.
//! Steps then leave the skill out, so the step's card says so before anyone merges it.

use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::PullRequests;
use crate::llm::thousands;
use crate::profile::Profile;
use crate::protocol::ReadyPullRequest;
use crate::repo_lessons::{git, has_commit};
use crate::repository_skills::{DIR, merged_skill_bytes};
use crate::skills::MAX_SKILL_BYTES;

/// A pull request's head and base, as its host reports them now.
pub(crate) struct Ends<'a> {
    /// Its branch and that branch's commit.
    pub(crate) branch: &'a str,
    pub(crate) head: &'a str,
    /// Its base branch and that branch's commit.
    pub(crate) base: &'a str,
    pub(crate) base_commit: &'a str,
}

/// The repository skills an open pull request changes, as its merge would make them.
#[derive(Debug, Default)]
pub(crate) struct SkillSizes {
    /// Which are over the limit once merged, or whose merged size isn't known, for the step's
    /// card.
    pub(crate) note: Option<String>,
    /// The head and base commit `note` is of, once they were measured.
    measured: Option<(String, String)>,
    /// The skills changed at a head on a base branch: that the base moved doesn't add any.
    changed: Option<(String, String, Vec<String>)>,
}

impl SkillSizes {
    /// Measures the skills the pull request at `ends` changes, in `clone` of folder `share`,
    /// unless it did at the same commits. What can't be measured is said, never fails the step,
    /// and is tried again at the next look.
    pub(crate) async fn look(
        &mut self,
        pulls: &dyn PullRequests,
        share: &str,
        clone: &Path,
        ends: &Ends<'_>,
    ) {
        let now = (ends.head.to_owned(), ends.base_commit.to_owned());
        if self.measured.as_ref() == Some(&now) {
            return;
        }
        self.measured = None;
        match self.measure(pulls, share, clone, ends).await {
            Ok(note) => {
                self.note = note.map(|note| crate::redact::redact(&note).0);
                self.measured = Some(now);
            }
            Err(error) => {
                self.note = Some(unmeasured(ends.base, &format!("{error:#}")));
            }
        }
    }

    /// [`Self::look`] for `ready`, which the boss watches without its folder's agent: in the
    /// boss's own clone of repository `slug` on `host`. Without one, it says nothing.
    pub(crate) async fn look_here(
        &mut self,
        profile: &Profile,
        (host, slug): (&str, &str),
        branch: &str,
        ready: &ReadyPullRequest,
    ) {
        let ends = Ends {
            branch,
            head: &ready.head,
            base: &ready.base,
            base_commit: &ready.base_commit,
        };
        match crate::repo_settings::linked(profile, host, slug) {
            Ok(None) => *self = Self::default(),
            Ok(Some(repo)) => {
                let pulls = super::ProfilePulls::new(profile.clone());
                self.look(&pulls, &repo.name, &repo.path, &ends).await;
            }
            Err(error) => {
                self.measured = None;
                self.note = Some(unmeasured(ends.base, &format!("{error:#}")));
            }
        }
    }

    async fn measure(
        &mut self,
        pulls: &dyn PullRequests,
        share: &str,
        clone: &Path,
        ends: &Ends<'_>,
    ) -> Result<Option<String>> {
        self.changed =
            (self.changed.take()).filter(|(head, base, _)| head == ends.head && base == ends.base);
        if let Some((.., skills)) = &self.changed
            && skills.is_empty()
        {
            return Ok(None);
        }
        for (branch, commit) in [(ends.branch, ends.head), (ends.base, ends.base_commit)] {
            if has_commit(clone, commit).await {
                continue;
            }
            let (repo, creds) = pulls.merge_repository(share).await?;
            creds.fetch_pr_branch(&repo, branch).await?;
            ensure!(
                has_commit(clone, commit).await,
                "{branch} no longer has the commit its host reported"
            );
        }
        if self.changed.is_none() {
            let skills = changed_skills(clone, ends).await?;
            self.changed = Some((ends.head.to_owned(), ends.base.to_owned(), skills));
        }
        let skills = self.changed.iter().flat_map(|(.., skills)| skills);
        let mut notes = Vec::new();
        for file in skills {
            let size = merged_skill_bytes(clone, ends.base_commit, ends.head, file)
                .await
                .with_context(|| format!("measuring {file}"))?;
            match size {
                // The merge conflicts as a whole, so no skill of it can be measured.
                None => {
                    return Ok(Some(unmeasured(ends.base, "the two conflict")));
                }
                Some(size) if size > MAX_SKILL_BYTES => notes.push(format!(
                    "repository skill {file} would be {} bytes once merged into {}, over the \
                     {} byte limit: steps would leave it out",
                    thousands(size),
                    ends.base,
                    thousands(MAX_SKILL_BYTES)
                )),
                Some(_) => {}
            }
        }
        Ok((!notes.is_empty()).then(|| notes.join("; ")))
    }
}

fn unmeasured(base: &str, why: &str) -> String {
    let note = format!(
        "the size of any repository skill it changes, once merged into {base}, isn't known: {why}"
    );
    crate::redact::redact(&note).0
}

/// Whether `path`, from the repository's top, is a repository skill's file.
fn is_skill(path: &str) -> bool {
    path.strip_prefix(DIR)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|file| file.ends_with(".md") && !file.contains('/'))
}

/// The skills the pull request adds or changes since it left its base.
async fn changed_skills(clone: &Path, ends: &Ends<'_>) -> Result<Vec<String>> {
    let range = format!("{}...{}", ends.base_commit, ends.head);
    let folder = format!(":(top,literal){DIR}");
    let diff = [
        "diff",
        "--name-only",
        "--no-renames",
        "--no-ext-diff",
        "--diff-filter=d",
        "-z",
        &range,
        "--",
        &folder,
    ];
    let files = git(clone, &diff).await?;
    Ok(files
        .split('\0')
        .filter(|file| is_skill(file))
        .map(str::to_owned)
        .collect())
}
