//! The `.proofkin/` change of a ready pull request whose merge the boss leaves to its owner
//! (#3040): what its card shows for Merge as owner, and the hash the owner's approval holds.
//! And [`MergeRule`]: whether the boss may merge a pull request by itself (#4620).

use serde::{Deserialize, Serialize};

use super::{Plan, RunPauses, Step};
use crate::owner_keeps::{Decision, Settings, Who, who_merges_with};
use crate::profile::{PlanMerge, Profile};
use crate::project::StepRepo;
use crate::protocol::{OwnerMerge, ReadyPullRequest};
use crate::pulls::ChangedFile;

/// What a pull request's plan says about who merges it. The merge queue keeps it with the pull
/// request (#4620), as another plan may merge it in a batch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeAsk {
    /// The project its plan names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Its step says `merge=owner`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_owner: bool,
    /// Its owner clicked Merge anyway on this ready head while a setting kept its merge with
    /// them: the merge is theirs, which the boss only makes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anyway: bool,
}

impl MergeAsk {
    pub(super) fn of(plan: &Plan, step: &Step, pauses: &RunPauses) -> Self {
        Self {
            project: plan.project.clone(),
            merge_owner: step.merge_owner,
            anyway: pauses.merged_anyway_head(&step.id).is_some(),
        }
    }

    /// Who merges `step`'s pull request of `repo` by the settings as saved now. A Merge anyway
    /// made before one of them kept the merge with its owner is dropped, and one made since goes
    /// no further once none that it overrides does, whoever merges then: neither says anything
    /// about a setting made after it.
    pub(super) fn settle(
        plan: &Plan,
        step: &Step,
        pauses: &RunPauses,
        repo: Option<StepRepo>,
        profile: &Profile,
    ) -> Ruling {
        let ruling = Self::of(plan, step, pauses).in_repo(repo).read(profile);
        if ruling.kept_by_place {
            pauses.drop_merge_anyway(&step.id, None);
        } else {
            pauses.unbind_merge_anyway(&step.id);
        }
        ruling
    }

    /// The question about a pull request of `repo`; none is a repository that isn't known.
    pub(super) fn in_repo(self, repo: Option<StepRepo>) -> MergeRule {
        MergeRule { ask: self, repo }
    }
}

/// The question whether the boss may merge a pull request by itself, asked again right before
/// each merge: the settings may have changed since the plan started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct MergeRule {
    ask: MergeAsk,
    repo: Option<StepRepo>,
}

/// Who merges a pull request, by the settings as saved now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ruling {
    pub decision: Decision,
    /// The boss makes the merge: by the settings, or as its owner's Merge anyway asked.
    pub boss_may: bool,
    /// Only its project's or its repository's setting, or one that couldn't be read, keeps it
    /// with its owner: their Merge anyway has the boss merge it.
    pub kept_by_place: bool,
}

impl MergeRule {
    pub(super) fn read(&self, profile: &Profile) -> Ruling {
        let settings = Settings::read(
            profile,
            self.ask.project.as_deref(),
            std::slice::from_ref(&self.repo),
        );
        let mut decision = who_merges_with(&settings, self.ask.merge_owner);
        let kept = decision.who == Who::Owner;
        // `from` names one of the settings that keep it, so the boss's is read by itself.
        let kept_by_place = kept
            && !self.ask.merge_owner
            && profile
                .reload()
                .is_ok_and(|boss| boss.config.plan_merge == PlanMerge::Auto);
        let anyway = kept_by_place && self.ask.anyway;
        if anyway {
            decision.why += " With Merge anyway, they asked the boss to merge this one.";
        }
        Ruling {
            boss_may: !kept || anyway,
            kept_by_place,
            decision,
        }
    }

    /// The same question, its owner's Merge anyway standing or not as `anyway` says.
    pub(super) fn with_anyway(&self, anyway: bool) -> Self {
        let mut rule = self.clone();
        rule.ask.anyway = anyway;
        rule
    }

    pub(super) fn boss_may(&self, profile: &Profile) -> bool {
        self.read(profile).boss_may
    }
}

impl OwnerMerge {
    pub(super) fn at(&self, ready: &ReadyPullRequest) -> bool {
        !self.base.is_empty()
            && !self.base_commit.is_empty()
            && self.head == ready.head
            && self.base == ready.base
            && self.base_commit == ready.base_commit
    }

    /// Only a confirmation of this card can skip another read. After a fresh read, the
    /// protected diff alone decides whether an earlier approval still stands.
    pub(super) fn confirmed_by(&self, approval: &super::OwnerMergeApproval) -> bool {
        !approval.base.is_empty()
            && !approval.base_commit.is_empty()
            && self.head == approval.head
            && self.base == approval.base
            && self.base_commit == approval.base_commit
            && self.diff_hash == approval.diff_hash
    }

    pub(super) fn mark_approved(&mut self, by: String) {
        self.approved = true;
        self.by = Some(by);
        self.approval_dropped_on_base_change = false;
    }

    pub(super) fn note_dropped_approval(&mut self, approval: &super::OwnerMergeApproval) {
        // An older approval without a recorded base isn't evidence that the base moved.
        self.approval_dropped_on_base_change = (!approval.base.is_empty()
            && approval.base != self.base)
            || (!approval.base_commit.is_empty() && approval.base_commit != self.base_commit);
    }
}

/// The most of the change a card shows, in bytes; the hash covers all of it.
const DIFF_LIMIT: usize = 12_000;

/// Whether `path`, a file a pull request changes as its repository's host names it, is the
/// repository's `.proofkin/` or in it, where Proofkin reads its skills, plan conventions and
/// settings, in any case.
pub(super) fn in_proofkin(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(".proofkin"))
}

/// What `ready` changes in `.proofkin/`, of the files `changed` its host lists:
/// none when it changes nothing there. A file moved into or out of `.proofkin/` counts. The
/// hash covers each file's path, old path, status and patch, so the same change at another head
/// or on a later base keeps it. When the host gives no patch for such a file, the hash covers
/// both ends of the diff, so an unseen change cannot carry over to a new base.
pub(super) fn protected_change(
    ready: &ReadyPullRequest,
    changed: &[ChangedFile],
) -> Option<OwnerMerge> {
    let mut protected: Vec<&ChangedFile> = changed
        .iter()
        .filter(|file| {
            in_proofkin(&file.filename)
                || file.previous_filename.as_deref().is_some_and(in_proofkin)
        })
        .collect();
    if protected.is_empty() {
        return None;
    }
    protected.sort_by(|a, b| {
        (&a.filename, &a.previous_filename).cmp(&(&b.filename, &b.previous_filename))
    });
    let mut files: Vec<String> = protected
        .iter()
        .flat_map(|file| std::iter::once(&file.filename).chain(&file.previous_filename))
        .filter(|path| in_proofkin(path))
        .cloned()
        .collect();
    files.sort();
    files.dedup();
    // Without a patch, the boss can't tell that file's change from another.
    let unseen = protected.iter().any(|file| file.patch.is_none());
    let hashed = serde_json::json!({
        "files": protected
            .iter()
            .map(|file| serde_json::json!([
                file.filename,
                file.previous_filename,
                file.status,
                file.patch,
            ]))
            .collect::<Vec<_>>(),
        "head": unseen.then_some((&ready.head, &ready.base, &ready.base_commit)),
    });
    let diff_hash = crate::evidence::sha256_hex(hashed.to_string().as_bytes());
    Some(OwnerMerge {
        head: ready.head.clone(),
        base: ready.base.clone(),
        base_commit: ready.base_commit.clone(),
        files,
        diff: diff_text(&protected),
        diff_hash,
        approved: false,
        approval_dropped_on_base_change: false,
        by: None,
    })
}

/// The change in `protected` as a card shows it: each file's name and how it changed, then its
/// patch, cut at [`DIFF_LIMIT`].
fn diff_text(protected: &[&ChangedFile]) -> String {
    let mut text = String::new();
    for file in protected {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&file.filename);
        match (&file.previous_filename, file.status.as_deref()) {
            (Some(previous), _) => text.push_str(&format!(" (renamed from {previous})")),
            (None, Some(status)) => text.push_str(&format!(" ({status})")),
            (None, None) => {}
        }
        text.push('\n');
        match &file.patch {
            Some(patch) => {
                text.push_str(patch);
                if !patch.ends_with('\n') {
                    text.push('\n');
                }
            }
            None => text.push_str("(no patch shown: see the pull request on its host)\n"),
        }
    }
    if text.len() <= DIFF_LIMIT {
        return text;
    }
    let mut cut = DIFF_LIMIT;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let left = text.len() - cut;
    text.truncate(cut);
    text.push_str(&format!(
        "\n… cut here: {left} more bytes; see the whole change on the pull request\n"
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, patch: Option<&str>) -> ChangedFile {
        ChangedFile {
            filename: name.to_owned(),
            status: Some("modified".to_owned()),
            patch: patch.map(str::to_owned),
            ..ChangedFile::default()
        }
    }

    /// Issue #4620: a Merge anyway on a merge its project keeps is no longer for that merge once
    /// the project lets it go, also while the boss leaves every merge to its owner: the project
    /// keeping merges again doesn't revive it.
    #[test]
    fn a_merge_anyway_ends_with_the_setting_it_overrides_whoever_merges_then() {
        use crate::owner_keeps::{KeepsChange, MergeKept};
        use crate::project::{Project, ProjectStore};

        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(dir.path(), "boss").unwrap();
        profile.config.plan_merge = PlanMerge::Auto;
        profile.save().unwrap();
        let shop = |merge| {
            let shop = Project::new("shop", &["acme/web".to_owned()], &[], None).unwrap();
            let change = KeepsChange {
                merge: Some(merge),
                delegate: None,
            };
            ProjectStore::update(&profile.projects_path(), |store| {
                Ok(store.replace(shop, change))
            })
            .unwrap();
        };
        let plan = Plan::parse("project: shop\nimpl @w:app Build\nship after impl pr @w:app Ship")
            .unwrap();
        let step = &plan.steps[1];
        let pauses = RunPauses::default();
        let settle = |profile: &Profile| MergeAsk::settle(&plan, step, &pauses, None, profile);

        shop(MergeKept::Owner);
        pauses.merge_anyway_of("ship", 3, "h1");
        assert!(settle(&profile).boss_may);
        let mut left = profile.clone();
        left.config.plan_merge = PlanMerge::Owner;
        left.save().unwrap();
        shop(MergeKept::Default);
        assert!(!settle(&left).boss_may);
        assert_eq!(pauses.merged_anyway_head("ship"), None);

        profile.save().unwrap();
        shop(MergeKept::Owner);
        assert!(!settle(&profile).boss_may);
        assert_eq!(pauses.merged_anyway("ship"), None);
    }

    /// The hash of a `.proofkin/` change stays the same for another head with the same change
    /// in `.proofkin/` and other files changed besides, changes with that change, and covers
    /// the head when the host shows nothing of what changed there.
    #[test]
    fn a_proofkin_change_hashes_what_changed_there_alone() {
        let at = |head: &str, base: &str, commit: &str| ReadyPullRequest {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
            head: head.into(),
            base: base.into(),
            base_commit: commit.into(),
            without_ci: None,
        };
        let h1 = at("h1", "main", "m1");
        let h2 = at("h2", "main", "m1");
        let conventions = file(".proofkin/plan-conventions.md", Some("@@ -1 +1 @@\n-a\n+b"));
        let readme = file("README.md", Some("@@ -1 +1 @@\n-x\n+y"));
        let first = protected_change(&h1, &[readme.clone(), conventions.clone()]).unwrap();
        assert_eq!(first.files, [".proofkin/plan-conventions.md"]);
        assert!(first.diff.contains("+b"), "{}", first.diff);
        assert!(!first.diff.contains("README"), "{}", first.diff);
        let later = protected_change(&h2, std::slice::from_ref(&conventions)).unwrap();
        assert_eq!(later.diff_hash, first.diff_hash);
        let other = file(".proofkin/plan-conventions.md", Some("@@ -1 +1 @@\n-a\n+c"));
        assert_ne!(
            protected_change(&h1, &[other]).unwrap().diff_hash,
            first.diff_hash
        );
        assert!(protected_change(&h1, &[readme]).is_none());
        let unseen = file(".PROOFKIN/skills/x.md", None);
        let unseen_hash = |ready: &ReadyPullRequest| {
            protected_change(ready, std::slice::from_ref(&unseen))
                .unwrap()
                .diff_hash
        };
        for changed in [h2, at("h1", "release", "m1"), at("h1", "main", "m2")] {
            assert_ne!(unseen_hash(&h1), unseen_hash(&changed));
        }
        let moved = ChangedFile {
            filename: "docs/plan-conventions.md".to_owned(),
            previous_filename: Some(".proofkin/plan-conventions.md".to_owned()),
            ..ChangedFile::default()
        };
        let moved = protected_change(&h1, &[moved]).unwrap();
        assert_eq!(moved.files, [".proofkin/plan-conventions.md"]);
        let long = file(".proofkin/big.md", Some(&"+é".repeat(DIFF_LIMIT)));
        let cut = protected_change(&h1, &[long]).unwrap();
        assert!(cut.diff.len() < DIFF_LIMIT + 200);
        assert!(cut.diff.contains("cut here"), "{} bytes", cut.diff.len());
    }
}
