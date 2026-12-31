//! Merging a pull request only after a worker reviewed its head (#4770), where its repository's
//! owner turned that on ([`crate::repo_settings::merge_after_review`]). The wait of each head is
//! kept with the peers' reviews ([`ReviewRecords`]), so it goes on after a restart: its limit
//! counts from when the first reviewer took the request, or from when the boss asked while no
//! reviewer can take it. The limit ends only this wait: sign-offs, the branch's rules and open
//! review threads hold the merge as before.

use std::time::Duration;

use anyhow::Result;

use crate::profile::Profile;
use crate::pulls::duration_words;
use crate::pulls::retry::PullRef;
use crate::pulls::review_records::{HeadWait, ReviewRecords};

/// What the wait for a worker's review says of a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Gate {
    /// The repository's merges don't wait for one.
    Off,
    /// It may merge: the head was reviewed, or the boss went on without a review, as this says.
    Open(Option<String>),
    /// It waits, for whom this says.
    Wait(String),
}

impl Gate {
    pub(super) fn waits(&self) -> bool {
        matches!(self, Self::Wait(_))
    }

    pub(super) fn wait_words(&self) -> Option<&str> {
        match self {
            Self::Wait(words) => Some(words),
            Self::Off | Self::Open(_) => None,
        }
    }

    /// Why the boss went on without a review.
    pub(super) fn went_on(&self) -> Option<&str> {
        match self {
            Self::Open(note) => note.as_deref(),
            Self::Off | Self::Wait(_) => None,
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
        Gate::Wait(format!(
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
    if records.is_reviewed(&pull.url, head)? {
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
        None => Gate::Wait(wait_words(&wait, limit)),
    })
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
