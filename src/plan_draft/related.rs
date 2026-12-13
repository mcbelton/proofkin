//! The tracker's other open issues, which a draft may take in (#2309): the drafter is told
//! those that no plan running here works on, and takes into the plan those that change the
//! same area or files as its work or build on it, each named with `issue=` on the step that does
//! its work. It leaves the others out, and asks the owner about one it is unsure of.

use std::sync::Arc;

use crate::boundary::wrap;
use crate::plan::NamedIssue;
use crate::plan::waits::Running;
use crate::profile::Profile;
use crate::team::{clip, one_line};
use crate::tracker::{self, Slot};

/// The most open issues the drafter is told of.
pub const MAX_OPEN_ISSUES: usize = 50;

/// An open issue of the tracker, as the drafter is told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenIssue {
    /// `#N` in the tracker's repository, or `owner/repo#N` in another.
    pub issue: NamedIssue,
    pub title: String,
    pub labels: Vec<String>,
}

/// The open issues of `profile`'s tracker, as its board's items have them: those kept as they
/// were last read, as the board shows them (see [`tracker::ItemCache`]). None when it has no
/// tracker on GitHub, or they can't be read.
pub async fn open_issues(profile: &Profile) -> Vec<OpenIssue> {
    let Ok(Some(config)) = tracker::TrackerConfig::load(&Slot::Main.path(profile)) else {
        return Vec::new();
    };
    // As the board reads its open items, so a draft finds them kept.
    let read = tracker::ItemsRead {
        state: Some(tracker::ItemState::Open),
        closed: false,
        depth: 1,
        ..Default::default()
    };
    let key = tracker::CacheKey::new(&profile.name, &config, &read);
    let owner = profile.clone();
    let connect: tracker::Connect = Arc::new(move || {
        let profile = owner.clone();
        Box::pin(async move { tracker::open(&profile, Slot::Main).await })
    });
    let Ok(kept) = tracker::item_cache().items(key, connect, false).await else {
        return Vec::new();
    };
    kept.items
        .into_iter()
        .filter(|item| item.kind == "issue" && item.open)
        .filter_map(|item| {
            let number = item.number?;
            let issue = match item.repo {
                Some(repo) => NamedIssue::Qualified { repo, number },
                None => NamedIssue::Local(number),
            };
            Some(OpenIssue {
                issue,
                title: item.title,
                labels: item.labels,
            })
        })
        .collect()
}

/// The prompt's section on the tracker's other open issues: those of `open` that no plan of
/// `running` works on, other than `own`, the issue the plan is for, at most [`MAX_OPEN_ISSUES`];
/// empty when none is left. A bare `#N` is in `tracker`, the tracker's repository.
pub(super) fn section(
    open: &[OpenIssue],
    running: &[Running],
    own: Option<&NamedIssue>,
    tracker: Option<&str>,
) -> String {
    let same = |a: &NamedIssue, b: &NamedIssue| {
        a.number() == b.number()
            && match (a.repo().or(tracker), b.repo().or(tracker)) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            }
    };
    let free: Vec<String> = open
        .iter()
        .filter(|one| own.is_none_or(|own| !same(&one.issue, own)))
        .filter(|one| {
            !running
                .iter()
                .any(|plan| plan.issues.iter().any(|issue| same(&one.issue, issue)))
        })
        .take(MAX_OPEN_ISSUES)
        .map(|one| {
            let labels = if one.labels.is_empty() {
                String::new()
            } else {
                format!(" (labels: {})", one.labels.join(", "))
            };
            format!(
                "- {} {}{labels}",
                one.issue,
                clip(&one_line(&one.title), 120)
            )
        })
        .collect();
    if free.is_empty() {
        return String::new();
    }
    format!(
        "## Other open issues\n\n\
         These issues of the tracker are open, and no plan running here works on them. Take \
         into this plan those that change the same area or the same files as its work, or that \
         build on its work or it on theirs: do each one's work in a step of the plan, with \
         `issue=` naming it on that step, so its pull request closes it. Leave the others out. \
         When you are unsure whether one belongs, leave it out and ask the owner about it in \
         the questions block, naming it.\n\n{}\n\n",
        wrap("open issues", &free.join("\n"))
    )
}
