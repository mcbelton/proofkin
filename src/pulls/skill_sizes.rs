//! Whether a plan's pull request makes a repository skill too large to use (#5014): one that
//! fits at the pull request's head can go over the limit once merged, as its base grew too.
//! Steps then leave the skill out, so the step's card says so before anyone merges it.

use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::{PullBase, PullRequests};
use crate::llm::thousands;
use crate::profile::Profile;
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
        match measure(pulls, share, clone, ends).await {
            Ok(note) => {
                self.note = note.map(|note| crate::redact::redact(&note).0);
                self.measured = Some(now);
            }
            Err(error) => {
                self.note = Some(unmeasured(ends.base, &format!("{error:#}")));
            }
        }
    }

    /// [`Self::look`] at `head` when its host doesn't report the commit of its `base`, as Azure
    /// DevOps doesn't while policies or conflicts hold the pull request. What was said of another
    /// head gives way to that the size isn't known. Otherwise it says nothing: each push waits
    /// for policies, and it is measured once they pass.
    pub(crate) fn base_unread(&mut self, head: &str, base: Option<&str>) {
        if self.note.is_none() || self.measured.as_ref().is_some_and(|(at, _)| at == head) {
            return;
        }
        self.measured = None;
        self.note = Some(unmeasured(
            base.unwrap_or("its base"),
            "its host doesn't report the base's commit until the pull request can merge",
        ));
    }

    /// [`Self::look`] for `branch` at `head` into `base`, which the boss watches without its
    /// folder's agent: in the boss's own clone of repository `slug` on `host`. Without one, it
    /// says nothing. When `base` is why it couldn't be read, what was measured at `head` stays,
    /// but not what was at another head.
    pub(crate) async fn look_here(
        &mut self,
        profile: &Profile,
        (host, slug): (&str, &str),
        branch: &str,
        head: &str,
        base: &Result<PullBase, String>,
    ) {
        let why = match (crate::repo_settings::linked(profile, host, slug), base) {
            (Ok(None), _) => {
                *self = Self::default();
                return;
            }
            (Ok(Some(repo)), Ok(base)) => {
                let pulls = super::ProfilePulls::new(profile.clone());
                let ends = Ends {
                    branch,
                    head,
                    base: &base.branch,
                    base_commit: &base.commit,
                };
                self.look(&pulls, &repo.name, &repo.path, &ends).await;
                return;
            }
            (Ok(Some(_)), Err(why)) => {
                if self.measured.as_ref().is_some_and(|(at, _)| at == head) {
                    return;
                }
                why.clone()
            }
            (Err(error), _) => format!("{error:#}"),
        };
        self.measured = None;
        let base = base.as_ref().map_or("its base", |base| &base.branch);
        self.note = Some(unmeasured(base, &why));
    }
}

async fn measure(
    pulls: &dyn PullRequests,
    share: &str,
    clone: &Path,
    ends: &Ends<'_>,
) -> Result<Option<String>> {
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
    let mut notes = Vec::new();
    // Read for each base: once it has a commit of the pull request, the skills that commit
    // changed are no longer the pull request's change.
    for file in changed_skills(clone, ends).await? {
        let size = merged_skill_bytes(clone, ends.base_commit, ends.head, &file)
            .await
            .with_context(|| format!("measuring {file}"))?;
        match size {
            // The merge conflicts as a whole, so no skill of it can be measured.
            None => {
                return Ok(Some(unmeasured(ends.base, "the two conflict")));
            }
            Some(size) if size > MAX_SKILL_BYTES => notes.push(format!(
                "repository skill {file} would be {} bytes once merged into {}, over the {} \
                 byte limit: steps would leave it out",
                thousands(size),
                ends.base,
                thousands(MAX_SKILL_BYTES)
            )),
            Some(_) => {}
        }
    }
    Ok((!notes.is_empty()).then(|| notes.join("; ")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::ProfilePulls;

    /// A pull request is warned of a skill its merge makes too large, until its base has its
    /// commit that changed the skill: what is over the limit then is the base's.
    #[tokio::test]
    async fn a_skill_change_its_base_took_in_is_no_longer_the_pull_requests() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clone");
        std::fs::create_dir_all(root.join(DIR)).unwrap();
        let run = async |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            let args = [&who[..], &["-c", "core.autocrlf=false"], args].concat();
            git(&root, &args).await.unwrap().trim().to_owned()
        };
        let commit = async |file: &str, text: &str| {
            std::fs::write(root.join(file), text).unwrap();
            run(&["add", "-A"]).await;
            run(&["commit", "-q", "-m", "Change a file"]).await;
            run(&["rev-parse", "HEAD"]).await
        };
        let file = format!("{DIR}/dev.md");
        let middle = "Rule.\n".repeat(20);
        let text = |top: usize, end: &str| format!("{}\n{middle}{end}\n", "x".repeat(top));
        run(&["init", "-q"]).await;
        let fork = commit(&file, &text(65_000, "Old.")).await;
        let skill = commit(&file, &text(65_000, "New.")).await;
        let head = commit("other.txt", "More work.\n").await;
        run(&["checkout", "-q", "--detach", &fork]).await;
        let grown = commit(&file, &text(66_000, "Old.")).await;
        run(&["merge", "-q", "--no-edit", &skill]).await;
        let took_in = run(&["rev-parse", "HEAD"]).await;
        let merged = merged_skill_bytes(&root, &took_in, &head, &file).await;
        assert!(merged.unwrap().unwrap() > MAX_SKILL_BYTES);

        let profile = Profile::open_in(&dir.path().join("profile"), "laptop").unwrap();
        let pulls = ProfilePulls::new(profile);
        let mut sizes = SkillSizes::default();
        for (base_commit, over) in [(&grown, true), (&took_in, false)] {
            let ends = Ends {
                branch: "step",
                head: &head,
                base: "main",
                base_commit,
            };
            sizes.look(&pulls, "app", &root, &ends).await;
            let note = sizes.note.as_deref();
            let said = note.is_some_and(|note| note.contains("steps would leave it out"));
            assert_eq!((said, note.is_some()), (over, over), "{note:?}");
        }
    }
}
