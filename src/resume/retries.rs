//! What happens next to each failed step of a run still going (#2961): its step card's
//! `retry`. A failed step can't run again until its run stops; then the boss resumes the run
//! by itself, as [`super::automatic`] decides for a run that stopped, or makes the resume its
//! owner queued ([`super::queued`]), or offers the owner a resume.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{AUTO_TRIES, GoOn, automatic, queued};
use crate::plan::{Plan, StepState, TimedOut};
use crate::profile::Profile;

/// Who resumes a failed step once its run stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryKind {
    /// The boss, by itself: every step that failed so far stopped on its machine or took
    /// longer than its timeout, and the owner, the plan and the automatic resumes used leave
    /// it to the boss.
    Automatic,
    /// The resume its owner queued.
    Queued,
    /// No one: the owner is offered a resume (or queues one now).
    Offer,
}

/// How a failed step goes on in the run that resumes its run (see [`GoOn`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryMode {
    /// It runs again.
    Again,
    /// It sends the work it built on back with its result first.
    SendBack,
}

/// What happens next to a failed step of a run still going.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Retry {
    pub kind: RetryKind,
    /// The run's steps still running (or not yet started): the resume waits for them to end.
    pub waits_for: Vec<String>,
    pub mode: RetryMode,
    /// How many times its timeout it runs again with: for a queued resume, as it asks (1 for
    /// one that sends its work back or doesn't give it a timeout); else 2 for a step its
    /// timeout cancelled (an automatic resume runs it with twice the time), and 1 otherwise.
    pub time_factor: u64,
    /// For a step its timeout cancelled: that timeout, in seconds, from which the Resume
    /// dialog writes the timeout a queued resume asks for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// For an automatic resume: which try it is ("automatic resume 1 of 2"), of how many.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_n: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_of: Option<usize>,
}

/// What happens next to each failed step of run `id`, while it goes on; nothing once it
/// has stopped.
pub fn of_going(profile: &Profile, id: &str) -> BTreeMap<String, Retry> {
    let Some(going) = queued::going(&profile.runs_in_progress_dir(), id) else {
        return BTreeMap::new();
    };
    let Ok(plan) = Plan::parse(&going.text) else {
        return BTreeMap::new();
    };
    let failed = |id: &str| match going.finished.get(id) {
        Some(StepState::Failed { error, .. }) => Some(error),
        _ => None,
    };
    if !plan.steps.iter().any(|step| failed(&step.id).is_some()) {
        return BTreeMap::new();
    }
    let waits_for: Vec<String> = plan
        .steps
        .iter()
        .filter(|step| !going.finished.contains_key(&step.id))
        .map(|step| step.id.clone())
        .collect();
    let queued = queued::queued(profile, id).ok().flatten();
    // The rules the boss applies once the run stops, to the steps that ended so far.
    let automatic = queued
        .is_none()
        .then(|| {
            let ended = plan
                .steps
                .iter()
                .filter_map(|step| Some((step, going.finished.get(&step.id)?)));
            let earlier = going.resumes.as_ref().and_then(|r| r.automatic.as_ref());
            automatic::follows(profile, &going.text, id, ended, earlier)
                .ok()
                .flatten()
        })
        .flatten();
    plan.steps
        .iter()
        .filter_map(|step| {
            let error = failed(&step.id)?;
            let timeout_secs = TimedOut::of_error(error)
                .filter(|_| step.availability.is_none())
                .map(|timed_out| timed_out.timeout);
            let doubled = if timeout_secs.is_some() { 2 } else { 1 };
            let (kind, mode, time_factor, try_number) = match (&queued, &automatic) {
                (Some(queued), _) => {
                    let (mode, factor) = match queued.ask.steps.get(&step.id) {
                        Some(GoOn::SendBack) => (RetryMode::SendBack, 1),
                        Some(GoOn::Again {
                            timeout: Some(timeout),
                            ..
                        }) => (RetryMode::Again, factor_of(timeout, timeout_secs)),
                        _ => (RetryMode::Again, 1),
                    };
                    (RetryKind::Queued, mode, factor, None)
                }
                (None, Some((automatic, _))) => (
                    RetryKind::Automatic,
                    RetryMode::Again,
                    doubled,
                    Some(automatic.try_number),
                ),
                (None, None) => (RetryKind::Offer, RetryMode::Again, doubled, None),
            };
            let retry = Retry {
                kind,
                waits_for: waits_for.clone(),
                mode,
                time_factor,
                timeout_secs,
                automatic_n: try_number,
                automatic_of: try_number.map(|_| AUTO_TRIES),
            };
            Some((step.id.clone(), retry))
        })
        .collect()
}

/// How many times `cancelled` (the timeout that cancelled a step, in seconds) the timeout
/// `asked` is, rounded and at least 1; 1 when either is unknown.
fn factor_of(asked: &str, cancelled: Option<u64>) -> u64 {
    match (crate::plan::parse_timeout(asked), cancelled) {
        (Ok(asked), Some(cancelled)) if cancelled > 0 => {
            (asked.saturating_add(cancelled / 2) / cancelled).max(1)
        }
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Issue #2961: a failed step's retry follows the rules the boss applies to a run that
    /// stopped. A machine stop is resumed automatically, as the second try after a first one;
    /// not once both automatic resumes are used, nor when the plan says `resume: off`, nor for
    /// a step that failed otherwise: those are offered.
    #[test]
    fn retry_follows_the_rules_of_automatic_resumes() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let stop = json!({
            "status": "failed",
            "error": "the provider is unavailable",
            "machine_stop": "the provider is unavailable",
        });
        let broke = json!({ "status": "failed", "error": "it broke" });
        let retry = |text: &str, a: &Value, tried: Option<usize>| {
            let resumes = tried
                .map(|n| json!({ "run": "r0", "automatic": { "try_number": n, "message": "" } }));
            let kept = json!({
                "run_id": "r1",
                "text": format!("{text}a @w:app Do it\nb @w:app Then that"),
                "finished": { "a": a },
                "resumes": resumes,
            });
            std::fs::write(dir.join("1.json"), kept.to_string()).unwrap();
            let retry = of_going(&profile, "r1").remove("a").unwrap();
            assert_eq!(retry.waits_for, ["b"]);
            (retry.kind, retry.automatic_n)
        };
        assert_eq!(retry("", &stop, None), (RetryKind::Automatic, Some(1)));
        assert_eq!(retry("", &stop, Some(1)), (RetryKind::Automatic, Some(2)));
        assert_eq!(retry("", &stop, Some(2)), (RetryKind::Offer, None));
        assert_eq!(
            retry("resume: off\n", &stop, None),
            (RetryKind::Offer, None)
        );
        assert_eq!(retry("", &broke, None), (RetryKind::Offer, None));
    }

    /// Issue #2961: a queued resume's retry says what it asks of each failed step, for the
    /// card and the Resume dialog: the work sent back with no more time, a timeout three times
    /// the one that cancelled it, or, for a step it doesn't name, the same time. A step its
    /// timeout cancelled carries that timeout.
    #[test]
    fn a_queued_retry_says_the_mode_and_time_its_resume_asks() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(profile.runs_dir().join("r1")).unwrap();
        let timed_out = json!({
            "status": "failed",
            "error": "cancelled: it took longer than its timeout=1h",
        });
        let kept = json!({
            "run_id": "r1",
            "text": "a @w:app Do it\nb @w:app That too\nc @w:app Then this",
            "finished": { "a": timed_out, "b": timed_out },
        });
        std::fs::write(dir.join("1.json"), kept.to_string()).unwrap();
        let retries = |a: Value| {
            let queued = json!({ "run": "r1", "ask": { "steps": { "a": a } }, "queued_unix": 1 });
            let file = profile.runs_dir().join("r1").join("queued-resume.json");
            std::fs::write(file, queued.to_string()).unwrap();
            let shown = |r: &Retry| (r.kind, r.mode, r.time_factor, r.timeout_secs);
            let retries = of_going(&profile, "r1");
            (shown(&retries["a"]), shown(&retries["b"]))
        };
        let queued = |mode, factor| (RetryKind::Queued, mode, factor, Some(3600));
        assert_eq!(
            retries(json!({ "how": "send_back" })),
            (queued(RetryMode::SendBack, 1), queued(RetryMode::Again, 1))
        );
        assert_eq!(
            retries(json!({ "how": "again", "timeout": "3h" })),
            (queued(RetryMode::Again, 3), queued(RetryMode::Again, 1))
        );
        assert_eq!(
            retries(json!({ "how": "again" })),
            (queued(RetryMode::Again, 1), queued(RetryMode::Again, 1))
        );
    }
}
