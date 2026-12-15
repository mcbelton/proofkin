//! What wakes Fix main first between its looks (#2522): the GitHub events of the repositories it
//! looks at, through the agent's shared subscription of each (see [`crate::github_events`]). A
//! workflow run that completed on a repository's default branch, or an issue labelled `P0`,
//! makes it look at once, as does the subscription connecting again, after which everything is
//! read again. Its timed look stays as the safety net: every minute while a repository's
//! subscription is down, every 5 to 10 minutes while all are up (see
//! [`crate::github_events::look_interval`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::future::select_all;

use super::{P0, SOON, TICK};
use crate::github_events::{self, Hub, Subject, Subscription};

/// The events about a repository's default branch that wake it.
const MAIN_EVENTS: &[&str] = &["workflow_run.completed"];
/// The events about the `P0` label that wake it.
const P0_EVENTS: &[&str] = &["issues.labeled"];
/// Its part, which spreads its look interval from the other parts'.
const PART: &str = "fix-main-first";

/// Fix main first's subscriptions, by repository (see the module's docs).
pub struct Wakes {
    hub: Hub,
    subs: BTreeMap<String, [Subscription; 2]>,
}

impl Wakes {
    /// None yet, on `hub`.
    pub fn new(hub: &Hub) -> Self {
        Self {
            hub: hub.clone(),
            subs: BTreeMap::new(),
        }
    }

    /// Subscribes to the events of `repos` (`host/owner/name`, or `owner/name` on github.com)
    /// that wake it, and to no other repository's.
    pub fn follow<'a>(&mut self, repos: impl IntoIterator<Item = &'a str>) {
        let wanted: BTreeSet<String> = repos.into_iter().map(github_events::key).collect();
        self.subs.retain(|repo, _| wanted.contains(repo));
        for repo in wanted {
            self.subs.entry(repo).or_insert_with_key(|repo| {
                let hold = self.hub.hold(repo);
                [
                    hold.subscribe(MAIN_EVENTS, Subject::DefaultBranch),
                    hold.subscribe(P0_EVENTS, Subject::Label(P0.to_owned())),
                ]
            });
        }
    }

    /// Waits until an event of a repository it follows wakes it, or a repository's subscription
    /// connects or drops; never while it follows none.
    pub async fn woken(&self) {
        if self.subs.is_empty() {
            return std::future::pending().await;
        }
        select_all(
            self.subs
                .values()
                .flatten()
                .map(|sub| Box::pin(sub.woken())),
        )
        .await;
    }

    /// How long until it looks again: [`SOON`] when it awaits a result (`soon`); else its look
    /// interval, which is a minute while the subscription of a repository it follows is down
    /// and 5 to 10 minutes while all are up; [`TICK`] while it follows none.
    pub fn wait(&self, soon: bool) -> Duration {
        let every = (self.subs.keys())
            .map(|repo| self.hub.look_every(repo, PART))
            .min()
            .unwrap_or(TICK);
        if soon { every.min(SOON) } else { every }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_events::{GithubEvent, LOOK_DOWN, LOOK_UP_MAX, LOOK_UP_MIN, Why};

    /// Whether `wakes` was woken since it last was.
    async fn woke(wakes: &Wakes) -> bool {
        tokio::time::timeout(Duration::ZERO, wakes.woken())
            .await
            .is_ok()
    }

    fn event(repo: &str, name: &str, action: &str) -> GithubEvent {
        GithubEvent {
            repo: repo.to_owned(),
            event: name.to_owned(),
            action: Some(action.to_owned()),
            ..GithubEvent::default()
        }
    }

    /// A workflow run that completed on the default branch of a repository Fix main first
    /// follows wakes it at once, as does an issue labelled P0 there (in any case) and its
    /// subscription connecting. A run on another branch or still running, another label, a
    /// comment on an issue, and any event of another repository don't; nor does anything once
    /// it follows the repository no more, which then has no subscription left.
    #[tokio::test]
    async fn a_run_completed_on_main_or_a_p0_label_wakes_fix_main_first_and_nothing_else_does() {
        let hub = Hub::default();
        let mut wakes = Wakes::new(&hub);
        assert!(!woke(&wakes).await, "it follows nothing yet");
        wakes.follow(["acme/app"]);
        let other = hub.hold("acme/other");

        let main_run = || GithubEvent {
            default_branch: true,
            reference: Some("main".to_owned()),
            ..event("acme/app", "workflow_run", "completed")
        };
        let labelled = |repo: &str, label: &str| GithubEvent {
            issue: Some(7),
            label: Some(label.to_owned()),
            ..event(repo, "issues", "labeled")
        };
        let quiet = [
            GithubEvent {
                default_branch: false,
                reference: Some("feature".to_owned()),
                ..main_run()
            },
            GithubEvent {
                action: Some("in_progress".to_owned()),
                ..main_run()
            },
            labelled("acme/app", "bug"),
            GithubEvent {
                issue: Some(7),
                ..event("acme/app", "issue_comment", "created")
            },
            GithubEvent {
                repo: "acme/other".to_owned(),
                ..main_run()
            },
            labelled("acme/other", P0),
        ];
        for event in &quiet {
            hub.publish(event);
            assert!(!woke(&wakes).await, "{event:?}");
        }

        hub.publish(&main_run());
        assert!(woke(&wakes).await, "a run completed on main");
        assert!(!woke(&wakes).await, "once");
        hub.publish(&labelled("github.com/acme/app", "p0"));
        assert!(woke(&wakes).await, "an issue labelled P0");
        hub.connected("acme/app", 100);
        assert!(woke(&wakes).await, "its subscription connected");

        wakes.follow([]);
        hub.publish(&main_run());
        assert!(!woke(&wakes).await);
        let held: Vec<String> = hub.statuses().into_iter().map(|s| s.repo).collect();
        assert_eq!(held, ["github.com/acme/other"]);
        drop(other);
    }

    /// Fix main first looks every minute while the subscription of a repository it follows is
    /// down, every 5 to 10 minutes once all are up, and every minute again once one drops; a
    /// minute while it awaits a result, whatever their state; and every few minutes, as before,
    /// while it follows none.
    #[test]
    fn fix_main_first_looks_every_minute_while_a_subscription_is_down_and_less_while_all_are_up() {
        let hub = Hub::default();
        let mut wakes = Wakes::new(&hub);
        assert_eq!(wakes.wait(false), TICK);
        assert_eq!(wakes.wait(true), SOON);
        wakes.follow(["acme/app", "github.com/acme/web"]);
        assert_eq!(wakes.wait(false), LOOK_DOWN);
        hub.connected("acme/app", 100);
        assert_eq!(wakes.wait(false), LOOK_DOWN, "acme/web is still down");
        hub.connected("acme/web", 100);
        let up = wakes.wait(false);
        assert!((LOOK_UP_MIN..=LOOK_UP_MAX).contains(&up), "{up:?}");
        assert_eq!(wakes.wait(true), SOON);
        hub.looking("acme/web", Why::Disconnected, None);
        assert_eq!(wakes.wait(false), LOOK_DOWN);
    }
}
