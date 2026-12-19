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

    /// Follows the head the step's `progress` says its pull request has.
    pub(super) fn saw(&self, progress: &Progress) {
        if let Some(ready) = &progress.ready_pull_request {
            self.events.set_head(Some(&ready.head));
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
