//! A boss's relay of GitHub events to the pull request steps it gave its peers (#2803): GitHub
//! lets a repository have one webhook forward, so the boss holds it, for its own parts and its
//! peers' steps alike, and sends each step the events its pull request's number, branch or head
//! names, and those about its repository's merge rules, in `pull_events`. Only what routes an
//! event goes, never its payload, and nothing of it is kept. A peer whose hello says the boss
//! relays them starts no forward of its own for the step (see
//! [`crate::github_events::Hub::hold_relayed`]); while the boss doesn't say its forward
//! listens, the step looks every 60 s, as before.

use std::sync::Arc;

use tokio::sync::Notify;

use crate::github_events::{Hub, Subject, Subscription};
use crate::protocol::{Message, Progress};

/// What a boss relays to one of its peers' pull request steps.
pub(super) struct EventRelay {
    /// The events about the step's pull request.
    events: Subscription,
    /// Those about its repository's merge rules.
    rules: Subscription,
    wake: Arc<Notify>,
}

impl EventRelay {
    /// The relay, through `hub`, of the pull request step whose first `progress` names its pull
    /// request, on branch `branch` at `head`; none for a repository off github.com, which has
    /// no forward. Its hold starts the repository's forward, unless one runs.
    pub(super) fn start(
        hub: &Hub,
        progress: &Progress,
        branch: Option<&str>,
        head: Option<&str>,
    ) -> Option<Self> {
        let pull = progress.pull.as_ref()?;
        let (host, slug) = pull.repository()?;
        if crate::github_events::Why::of_host(&host).is_some() {
            return None;
        }
        let hold = hub.hold(&format!("{host}/{slug}"));
        let wake = Arc::new(Notify::new());
        let events = hold.subscribe_with(
            crate::pulls::STEP_EVENTS,
            Subject::PullRequest(pull.number),
            wake.clone(),
        );
        events.set_branch(branch);
        events.set_head(head);
        let rules = hold.subscribe_with(
            crate::pulls::merge_rules::RULE_EVENTS,
            Subject::Repository,
            wake.clone(),
        );
        let relay = Self {
            events,
            rules,
            wake,
        };
        relay.saw(progress);
        Some(relay)
    }

    /// Follows the head the step's `progress` says its pull request has: the one it last read,
    /// else the one it found ready to merge.
    pub(super) fn saw(&self, progress: &Progress) {
        let head = (progress.head.as_deref())
            .or_else(|| (progress.ready_pull_request.as_ref()).map(|ready| ready.head.as_str()));
        if let Some(head) = head {
            self.events.set_head(Some(head));
        }
    }

    /// Waits until it has something to send: an event, or its forward connected or dropped.
    /// Forever without a relay.
    pub(super) async fn woken(relay: Option<&Self>) {
        match relay {
            Some(relay) => relay.wake.notified().await,
            None => std::future::pending().await,
        }
    }

    /// What it sends task `task_id`'s peer now: whether its forward listens, the events it
    /// heard since it last sent, and whether the step reads everything again.
    pub(super) fn message(&mut self, task_id: u64) -> Message {
        let reread = self.events.reconnected() | self.rules.reconnected();
        let mut events = self.events.heard();
        events.extend(self.rules.heard());
        Message::PullEvents {
            task_id,
            listening: self.events.hold().listening(),
            events,
            reread,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_events::GithubEvent;
    use crate::protocol::Phase;

    /// The events the relay's next message carries.
    fn sent(relay: &mut EventRelay) -> Vec<GithubEvent> {
        match relay.message(1) {
            Message::PullEvents { events, .. } => events,
            other => panic!("not pull events: {other:?}"),
        }
    }

    /// A boss relays a check event that names only its head, no pull request or branch, for the
    /// head the step's ordinary progress last read, as a round or a base merge pushed it before
    /// CI passes: not only once the step says its pull request is ready.
    #[test]
    fn the_relay_follows_the_head_each_progress_says_before_ci_passes() {
        let hub = Hub::default();
        let mut progress = Progress::new(Phase::PullRequest, "waiting for CI");
        progress.pull = Some(crate::pulls::retry::PullRef {
            number: 7,
            url: "https://github.com/octo/repo/pull/7".to_owned(),
        });
        let mut relay = EventRelay::start(&hub, &progress, Some("feature"), Some("old")).unwrap();
        let checked = |head: &str| GithubEvent {
            repo: "github.com/octo/repo".to_owned(),
            event: "check_run".to_owned(),
            action: Some("completed".to_owned()),
            head: Some(head.to_owned()),
            ..GithubEvent::default()
        };
        hub.publish(&checked("new"));
        assert!(sent(&mut relay).is_empty());

        progress.head = Some("new".into());
        relay.saw(&progress);
        hub.publish(&checked("new"));
        hub.publish(&checked("old"));
        assert_eq!(sent(&mut relay), [checked("new")]);
    }
}
