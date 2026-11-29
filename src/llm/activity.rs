use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::protocol::{Activity, ActivityCheck};

const REPORT_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    summary: Activity,
    last_event: Option<Instant>,
    notes: VecDeque<String>,
}

/// A model attempt's activity, kept even when the attempt returns an error.
#[derive(Clone)]
pub struct ActivityReporter(watch::Sender<State>);

impl Default for ActivityReporter {
    fn default() -> Self {
        Self(watch::channel(State::default()).0)
    }
}

impl ActivityReporter {
    /// Records a model event and, if it was a message, keeps a short redacted note.
    pub fn record(&self, message: Option<&str>, update: impl FnOnce(&mut Activity)) {
        let now = Instant::now();
        let note: Option<String> = message
            .and_then(|text| text.lines().next())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                // Keep token separators while dropping terminal controls.
                let line: String = line
                    .chars()
                    .filter_map(|ch| {
                        if ch.is_control() {
                            ch.is_whitespace().then_some(' ')
                        } else {
                            Some(ch)
                        }
                    })
                    .collect();
                crate::redact::redact(&line).0.chars().take(140).collect()
            });
        self.0.send_modify(|state| {
            update(&mut state.summary);
            if let Some(note) = note {
                if state.notes.len() == 3 {
                    state.notes.pop_front();
                }
                state.notes.push_back(note.clone());
                state.summary.note = Some(note);
            }
            state.last_event = Some(now);
        });
    }

    pub(crate) fn handoff(&self) -> (Vec<ActivityCheck>, Vec<String>) {
        let state = self.0.borrow();
        (
            state.summary.checks.clone(),
            state.notes.iter().cloned().collect(),
        )
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Activity {
        self.0.borrow().summary.clone()
    }

    /// Follows the run without holding up its result or reporting after it ends.
    pub(crate) async fn during<T>(
        &self,
        run: impl Future<Output = T>,
        mut send: impl FnMut(Activity),
    ) -> T {
        let mut changes = self.0.subscribe();
        let follow = async {
            if changes.borrow().last_event.is_none() {
                changes.changed().await.expect("reporter is still here");
            }
            loop {
                let summary = {
                    let state = changes.borrow_and_update();
                    let mut summary = state.summary.clone();
                    summary.idle_secs = state.last_event.map_or(0, |at| at.elapsed().as_secs());
                    summary
                };
                send(summary);
                let sent = Instant::now();
                sleep_until(sent + REPORT_INTERVAL).await;
                if let Ok(changed) = timeout_at(sent + HEARTBEAT, changes.changed()).await {
                    changed.expect("reporter is still here");
                }
            }
        };
        tokio::select! {
            biased;
            result = run => result,
            _ = follow => unreachable!("activity reporting runs until the model ends"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn activity_updates_coalesce_at_15_seconds_and_heartbeat_at_two_minutes() {
        let activity = ActivityReporter::default();
        let start = Instant::now();
        let mut sent = Vec::new();
        activity
            .during(
                async {
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(2)).await;
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(4)).await;
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(140)).await;
                },
                |summary| {
                    sent.push((
                        start.elapsed().as_secs(),
                        summary.tool_calls,
                        summary.idle_secs,
                    ));
                },
            )
            .await;
        assert_eq!(sent, [(0, 1, 0), (15, 3, 11), (135, 3, 131)]);
    }
}
