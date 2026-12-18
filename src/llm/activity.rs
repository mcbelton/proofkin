use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::protocol::{Activity, ActivityCheck};
use crate::step_activity::{AttemptLog, EventKind};

const REPORT_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT: Duration = Duration::from_secs(120);
/// The most characters of a model message a note keeps.
const NOTE_CHARS: usize = 140;

/// `line` as a note: whole if it fits in [`NOTE_CHARS`] characters, else cut after its last
/// word that fits (mid-word only for a long run without spaces), with an ellipsis.
fn short_note(line: &str) -> String {
    if line.chars().count() <= NOTE_CHARS {
        return line.to_owned();
    }
    // The ellipsis takes the place of the space (or the last character) it's cut at.
    let head: String = line.chars().take(NOTE_CHARS).collect();
    match head
        .rfind(' ')
        .filter(|&at| head[..at].chars().count() >= NOTE_CHARS / 2)
    {
        Some(at) => format!("{}…", head[..at].trim_end()),
        None => format!("{}…", line.chars().take(NOTE_CHARS - 1).collect::<String>()),
    }
}

#[derive(Default)]
struct State {
    summary: Activity,
    last_event: Option<Instant>,
    notes: VecDeque<String>,
}

/// A model attempt's activity, kept even when the attempt returns an error.
#[derive(Clone)]
pub struct ActivityReporter(watch::Sender<State>, Option<AttemptLog>);

impl Default for ActivityReporter {
    fn default() -> Self {
        Self(watch::channel(State::default()).0, None)
    }
}

impl ActivityReporter {
    /// A reporter that also logs the model's key events in its attempt's `log` (#2783).
    pub fn logging(log: AttemptLog) -> Self {
        Self(watch::channel(State::default()).0, Some(log))
    }

    /// Logs an event of the model's in its attempt's log, if it keeps one.
    pub(crate) fn log(&self, kind: EventKind, ok: Option<bool>, text: &str) {
        if let Some(log) = &self.1 {
            log.push(kind, ok, text);
        }
    }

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
                crate::redact::redact(&line).0
            })
            .map(|line| short_note(&line));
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

    /// Whether the model's last event came less than `window` ago.
    pub(crate) fn active_within(&self, window: Duration) -> bool {
        self.0
            .borrow()
            .last_event
            .is_some_and(|at| at.elapsed() < window)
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

    #[test]
    fn a_long_note_is_cut_after_a_word_with_an_ellipsis() {
        let activity = ActivityReporter::default();
        let note = |message: &str| {
            activity.record(Some(message), |_| {});
            activity.snapshot().note.unwrap()
        };
        let cut = note(&format!("{}even after verifying it", "word ".repeat(27)));
        assert!(cut.ends_with(" word even…"), "{cut}");
        assert!(cut.chars().count() <= NOTE_CHARS, "{cut}");
        let unbroken = note(&"x".repeat(200));
        assert_eq!(unbroken, format!("{}…", "x".repeat(NOTE_CHARS - 1)));
        assert_eq!(note("Short and whole\nnot this line"), "Short and whole");
    }
}
