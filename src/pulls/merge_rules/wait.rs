//! The boss's wait for a base branch's merge rules before it merges a plan pull request
//! (#2496), woken by its repository's GitHub events (#2522). While the wait holds the
//! repository, a change to its rulesets, its classic branch protection or its merge queue
//! wakes the wait at once to read the rules again. Looking stays as the safety net: the rules
//! are read again once the part's look interval ([`crate::github_events::look_interval`]) has
//! passed since they were last read, and after the repository's subscription connects or
//! drops, as events may have been missed meanwhile.

use std::time::Duration;

use tokio::time::Instant;

use crate::github_events::{Hub, Subject, Subscription};

/// The events that change what a repository's merge rules are: its rulesets, its classic
/// branch protection and its merge queue.
pub const RULE_EVENTS: &[&str] = &[
    "repository_ruleset",
    "branch_protection_rule",
    "merge_group",
];

/// A wait for the merge rules of a repository's branch, which holds the repository's GitHub
/// event subscription while it is kept.
pub struct RulesWait {
    sub: Subscription,
    /// The part it is, for its look interval.
    part: String,
    /// When the rules were last read.
    read_at: Option<Instant>,
}

impl RulesWait {
    /// A wait for the rules of branch `branch` of `repo` (`host/owner/name`), subscribed in
    /// `hub` to the repository's [`RULE_EVENTS`].
    pub fn new(hub: &Hub, repo: &str, branch: &str) -> Self {
        let sub = hub.hold(repo).subscribe(RULE_EVENTS, Subject::Repository);
        let part = format!("{}:{branch} merge rules", sub.hold().repo());
        Self {
            sub,
            part,
            read_at: None,
        }
    }

    /// How long the rules are kept before they are read again: the contract's look interval,
    /// 60 s while the repository's subscription is down and 5 to 10 minutes while it is up.
    pub fn every(&self) -> Duration {
        self.sub.look_every(&self.part)
    }

    /// Says the rules are being read now. A rule event that comes during the read still wakes
    /// the next wait.
    pub fn reading(&mut self) {
        self.read_at = Some(Instant::now());
    }

    /// Waits for up to `most`, or until a rule event of its repository comes or the
    /// repository's subscription connects or drops; then says whether the rules must be read
    /// again: a rule event, a drop or a connect woke it, or they were kept for [`Self::every`].
    pub async fn wait(&mut self, most: Duration) -> bool {
        let woke = tokio::select! {
            biased;
            () = self.sub.woken() => true,
            () = tokio::time::sleep(most) => false,
        };
        let reconnected = self.sub.reconnected();
        let kept = self.read_at.is_none_or(|at| at.elapsed() >= self.every());
        woke || reconnected || kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_events::{GithubEvent, LOOK_DOWN, LOOK_UP_MAX, LOOK_UP_MIN, look_interval};

    fn event(repo: &str, name: &str) -> GithubEvent {
        GithubEvent {
            repo: repo.to_owned(),
            event: name.to_owned(),
            action: Some("edited".to_owned()),
            ..GithubEvent::default()
        }
    }

    /// Waits up to `most` and says whether `wait` said to read again, and how long it took.
    async fn waited(wait: &mut RulesWait, most: Duration) -> (bool, Duration) {
        let started = Instant::now();
        let again = wait.wait(most).await;
        (again, started.elapsed())
    }

    /// A ruleset, classic branch protection or merge queue event of its repository wakes the
    /// merge-rules wait at once to read the rules again. The same events of another
    /// repository, and other events of its own, don't: it waits its time and keeps the rules.
    #[tokio::test(start_paused = true)]
    async fn rule_events_of_its_repository_wake_the_merge_rules_wait_to_read_them_again() {
        let hub = Hub::default();
        let other = hub.hold("github.com/octo/other");
        let _also = other.subscribe(RULE_EVENTS, Subject::Repository);
        let mut wait = RulesWait::new(&hub, "github.com/octo/repo", "main");
        let hour = Duration::from_secs(60 * 60);
        for name in RULE_EVENTS {
            wait.reading();
            assert_eq!(hub.publish(&event("octo/repo", name)), 1, "{name}");
            assert_eq!(
                waited(&mut wait, hour).await,
                (true, Duration::ZERO),
                "{name}"
            );
        }

        wait.reading();
        let second = Duration::from_secs(1);
        for name in RULE_EVENTS {
            assert_eq!(hub.publish(&event("octo/other", name)), 1, "{name}");
            assert_eq!(waited(&mut wait, second).await, (false, second), "{name}");
        }
        for name in ["check_suite", "pull_request_review", "push"] {
            hub.publish(&event("octo/repo", name));
            assert_eq!(waited(&mut wait, second).await, (false, second), "{name}");
        }
    }

    /// The merge-rules wait reads the rules again once the contract's look interval has passed
    /// since it last read them: 60 s while its repository's subscription is down, 5 to 10
    /// minutes while it is up. A connect, the first or a later one, wakes it at once to read
    /// them again, once.
    #[tokio::test(start_paused = true)]
    async fn the_merge_rules_wait_reads_again_on_its_look_interval_and_after_a_reconnect() {
        let hub = Hub::default();
        let mut wait = RulesWait::new(&hub, "octo/repo", "main");
        assert!(wait.wait(Duration::ZERO).await, "never read");
        let half = LOOK_DOWN / 2;
        wait.reading();
        assert_eq!(wait.every(), LOOK_DOWN);
        assert_eq!(waited(&mut wait, half).await, (false, half));
        assert_eq!(waited(&mut wait, half).await, (true, half));

        wait.reading();
        hub.connected("octo/repo", 100);
        assert_eq!(waited(&mut wait, LOOK_DOWN).await, (true, Duration::ZERO));
        let up = wait.every();
        assert_eq!(
            up,
            look_interval(true, "github.com/octo/repo:main merge rules")
        );
        assert!((LOOK_UP_MIN..=LOOK_UP_MAX).contains(&up));
        wait.reading();
        let short = up - Duration::from_secs(1);
        assert_eq!(waited(&mut wait, short).await, (false, short));
        let second = Duration::from_secs(1);
        assert_eq!(waited(&mut wait, second).await, (true, second));

        wait.reading();
        hub.connected("octo/repo", 200);
        assert_eq!(waited(&mut wait, up).await, (true, Duration::ZERO));
        wait.reading();
        assert_eq!(waited(&mut wait, second).await, (false, second));
    }
}
