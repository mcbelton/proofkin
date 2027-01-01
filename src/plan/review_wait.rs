//! Merging a pull request only after a worker reviewed its head (#4770), where its repository's
//! owner turned that on ([`crate::repo_settings::merge_after_review`]). The wait of each head is
//! kept with the peers' reviews ([`ReviewRecords`]), so it goes on after a restart: its limit
//! counts from when the first reviewer took the request, or from when the boss asked while no
//! reviewer can take it. The limit ends only this wait: sign-offs, the branch's rules and open
//! review threads hold the merge as before, and so does a review of the head that requests
//! changes no thread holds. A review by an agent that did the work, or of a part of the diff,
//! isn't the one it waits for ([`ReviewRecord::reviewed`]).

use std::time::Duration;

use anyhow::Result;

use crate::profile::Profile;
use crate::pulls::duration_words;
use crate::pulls::retry::PullRef;
use crate::pulls::review_records::{HeadWait, ReviewRecord, ReviewRecords, Side};

/// How long the boss has to find out who reviews a head.
const FINDS_REVIEWER: Duration = Duration::from_secs(2 * 60);

/// What the wait for a worker's review says of a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Gate {
    /// The repository's merges don't wait for one.
    Off,
    /// It may merge: the head was reviewed, or the boss went on without a review, as this says.
    Open(Option<String>),
    /// It waits, for whom `words` says; `comes` while a worker reviews the head, or was just
    /// asked to.
    Wait { words: String, comes: bool },
}

impl Gate {
    fn stuck(words: String) -> Self {
        Self::Wait {
            words,
            comes: false,
        }
    }

    pub(super) fn waits(&self) -> bool {
        matches!(self, Self::Wait { .. })
    }

    /// Whether it waits for a review that is on its way.
    pub(super) fn comes(&self) -> bool {
        matches!(self, Self::Wait { comes: true, .. })
    }

    pub(super) fn wait_words(&self) -> Option<&str> {
        match self {
            Self::Wait { words, .. } => Some(words),
            Self::Off | Self::Open(_) => None,
        }
    }

    /// Why the boss went on without a review.
    pub(super) fn went_on(&self) -> Option<&str> {
        match self {
            Self::Open(note) => note.as_deref(),
            Self::Off | Self::Wait { .. } => None,
        }
    }
}

/// Whether the merges of `pull`'s repository wait for a worker's review.
pub(super) fn is_on(profile: &Profile, pull: &PullRef) -> bool {
    pull.repository().is_some_and(|(host, slug)| {
        crate::repo_settings::merge_after_review(profile, &host, &slug)
            .is_ok_and(|settings| settings.merge_after_peer_review)
    })
}

/// Whether the merge of `pull` at `head` waits for a worker's review at `now_ms`. The first look
/// at a head starts its wait. It waits too while the boss can't read whether it has to.
pub(super) fn gate(profile: &Profile, pull: &PullRef, head: &str, now_ms: u64) -> Gate {
    checked(profile, pull, head, now_ms).unwrap_or_else(|error| {
        Gate::stuck(format!(
            "waiting for a worker's review of this head: the boss couldn't read whether one is \
             in: {}",
            crate::redact::redact(&format!("{error:#}")).0
        ))
    })
}

fn checked(profile: &Profile, pull: &PullRef, head: &str, now_ms: u64) -> Result<Gate> {
    let Some((host, slug)) = pull.repository() else {
        return Ok(Gate::Off);
    };
    let settings = crate::repo_settings::merge_after_review(profile, &host, &slug)?;
    if !settings.merge_after_peer_review {
        return Ok(Gate::Off);
    }
    let records = ReviewRecords::of(profile);
    let mut of_head = records.of_pull(Side::Asked, &pull.url)?;
    of_head.retain(|record| record.is_of(head));
    if let Some(record) = of_head.iter().find(|record| record.has_unthreaded()) {
        return Ok(Gate::stuck(unthreaded_words(record)));
    }
    if of_head.iter().any(|record| record.reviewed(head)) {
        return Ok(Gate::Open(None));
    }
    let limit = Duration::from_secs(60 * u64::from(settings.peer_review_limit_minutes.get()));
    let wait = records.wait(&pull.url, head, now_ms, |wait| {
        if wait.went_on.is_none() && is_over(wait, limit, now_ms) {
            wait.went_on = Some(went_on_words(wait, limit));
        }
    })?;
    Ok(match wait.went_on {
        Some(note) => Gate::Open(Some(note)),
        None => Gate::Wait {
            words: wait_words(&wait, limit),
            comes: comes(&wait, now_ms),
        },
    })
}

/// Whether a worker reviews the head, or the boss still finds out who can.
fn comes(wait: &HeadWait, now_ms: u64) -> bool {
    let asked = Duration::from_millis(now_ms.saturating_sub(wait.asked_ms));
    !wait.reviewers.is_empty() || wait.why.is_none() && asked < FINDS_REVIEWER
}

/// Why `record`, a review that requests changes, holds the merge of its head without a limit.
fn unthreaded_words(record: &ReviewRecord) -> String {
    let what = match record.answer.unthreaded {
        Some(1) => "a change that has no review thread".to_owned(),
        Some(count) => format!("{count} changes that have no review thread"),
        None => {
            "changes, and its version is too old to say whether each has a review thread".to_owned()
        }
    };
    let link = record.answer.url.as_deref().unwrap_or(&record.pull);
    format!(
        "waiting for a new head, or for a person to merge: {} requested {what} ({link})",
        record.name
    )
}

fn is_over(wait: &HeadWait, limit: Duration, now_ms: u64) -> bool {
    let since = match &wait.taken {
        Some(taken) => taken.at_ms,
        // One of them may still take it.
        None if !wait.reviewers.is_empty() => return false,
        None => wait.asked_ms,
    };
    u128::from(now_ms.saturating_sub(since)) >= limit.as_millis()
}

fn no_reviewer(wait: &HeadWait) -> &str {
    wait.why
        .as_deref()
        .unwrap_or("the boss asked no peer to review it")
}

fn wait_words(wait: &HeadWait, limit: Duration) -> String {
    let reviewers = wait.reviewers.join(" or ");
    let what = if reviewers.is_empty() {
        format!(
            "waiting for a worker's review of this head: {}",
            no_reviewer(wait)
        )
    } else {
        format!("waiting for {reviewers}'s review of this head")
    };
    let from = match &wait.taken {
        Some(taken) => format!("{} took it", taken.peer),
        None if reviewers.is_empty() => "it asked for one".to_owned(),
        None => format!("{reviewers} takes it"),
    };
    format!(
        "{what}; the boss goes on without it {} after {from}",
        duration_words(limit)
    )
}

fn went_on_words(wait: &HeadWait, limit: Duration) -> String {
    let limit = duration_words(limit);
    let why = match &wait.taken {
        Some(taken) if wait.reviewers.is_empty() && wait.why.is_some() => format!(
            "none came in {limit} after {} took it, and {}",
            taken.peer,
            no_reviewer(wait)
        ),
        Some(taken) => format!("{} took it and posted none in {limit}", taken.peer),
        None => format!(
            "none came in {limit} after it asked for one, and {}",
            no_reviewer(wait)
        ),
    };
    format!("the boss went on without a worker's review of this head: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::peer_review::{ReviewAnswer, ReviewOutcome};
    use crate::repo_settings::MergeAfterReviewChange;

    const HEAD: &str = "abc123";
    const MINUTE: u64 = 60_000;

    /// What the gate of a pull request's head says now, and past the limit, once the peers in
    /// `reviews` reviewed it.
    fn gates(reviews: Vec<ReviewRecord>) -> [Gate; 2] {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let app = crate::github::Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: dir.path().join("app"),
            branch: "main".into(),
        };
        let store = crate::github::RepoStore {
            repos: vec![app.clone()],
        };
        store.save(&profile.repos_path()).unwrap();
        let by = crate::repo_lessons::By {
            name: "boss".into(),
            id: "id".into(),
        };
        let on = MergeAfterReviewChange {
            merge_after_peer_review: Some(true),
            peer_review_limit_minutes: None,
        };
        on.save(&profile, &app, &by, "the command line").unwrap();
        let pull = PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        for review in reviews {
            let records = ReviewRecords::of(&profile);
            records.add(Side::Asked, review).unwrap();
        }
        [0, 61 * MINUTE].map(|at| gate(&profile, &pull, HEAD, at))
    }

    fn review(answer: ReviewAnswer) -> ReviewRecord {
        let pull = "https://github.com/acme/app/pull/7".to_owned();
        ReviewRecord {
            peer: iroh::SecretKey::generate().public(),
            name: "ada".into(),
            offer: None,
            by_author: false,
            by_worker: false,
            answer: ReviewAnswer {
                url: Some(format!("{pull}#pullrequestreview-5")),
                head: Some(HEAD.into()),
                ..answer
            },
            pull,
        }
    }

    fn requested(unthreaded: Option<usize>) -> ReviewRecord {
        review(ReviewAnswer {
            outcome: ReviewOutcome::ChangesRequested,
            unthreaded,
            ..ReviewAnswer::default()
        })
    }

    /// Issue #4770: a review that requests a change no review thread holds keeps the merge
    /// waiting, also past the limit and after another peer's review, and the card says why with
    /// its link. So does one of an older reviewer, which doesn't say whether each has a thread.
    #[test]
    fn a_change_requested_without_a_thread_holds_the_merge_also_past_the_limit() {
        let fine = || {
            review(ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                ..ReviewAnswer::default()
            })
        };
        assert_eq!(gates(vec![fine()])[0], Gate::Open(None));
        assert_eq!(gates(vec![requested(Some(0))])[0], Gate::Open(None));
        for (unthreaded, what) in [
            (Some(1), "ada requested a change that has no review thread"),
            (
                Some(3),
                "ada requested 3 changes that have no review thread",
            ),
            (
                None,
                "ada requested changes, and its version is too old to say whether each has a \
                 review thread",
            ),
        ] {
            for gate in gates(vec![requested(unthreaded), fine()]) {
                assert!(gate.waits() && !gate.comes(), "{gate:?}");
                assert_eq!(
                    gate.wait_words().unwrap(),
                    format!(
                        "waiting for a new head, or for a person to merge: {what} \
                         (https://github.com/acme/app/pull/7#pullrequestreview-5)"
                    )
                );
            }
        }
    }

    /// Issue #4770: neither a review of a part of the diff nor one by an agent that did the work
    /// opens the merge: it waits up to the limit, as when no peer can review.
    #[test]
    fn a_review_of_a_part_or_by_the_works_own_agent_doesnt_open_the_merge() {
        let commented = || ReviewAnswer {
            outcome: ReviewOutcome::Commented,
            unthreaded: Some(0),
            ..ReviewAnswer::default()
        };
        let part = review(ReviewAnswer {
            unread: vec!["src/last.rs".into()],
            ..commented()
        });
        let own = ReviewRecord {
            by_worker: true,
            ..review(commented())
        };
        for record in [part, own] {
            let [now, later] = gates(vec![record]);
            assert!(now.waits(), "{now:?}");
            assert!(later.went_on().is_some(), "{later:?}");
        }
    }
}
