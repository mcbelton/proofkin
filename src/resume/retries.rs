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
    /// The run going, whose resume this is: its step cards have no saved run yet.
    pub run: String,
    /// The run's steps still running (or not yet started): the resume waits for them to end.
    pub waits_for: Vec<String>,
    pub mode: RetryMode,
    /// The steps it may send its work back to, done again with its result, as the resume would
    /// let it; none when it can only run again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub send_back: Vec<String>,
    /// How many times its timeout it runs again with, rounded: for a queued resume, as it asks
    /// (1 for one that sends its work back or doesn't give it a timeout); else, for a step its
    /// timeout cancelled, as an automatic resume runs it (twice, at most 7 days), and 1
    /// otherwise.
    pub time_factor: u64,
    /// For a step its timeout cancelled: that timeout, in seconds, from which the Resume
    /// dialog writes the timeout a queued resume asks for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// For a step its timeout cancelled that runs again: the timeout it runs again with, in
    /// seconds, as `time_factor` rounds it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_timeout_secs: Option<u64>,
    /// For an automatic resume: which try it is ("automatic resume 1 of 2"), of how many.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_n: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_of: Option<usize>,
    /// Whether it has unfinished work a timeout cut short, which a resume goes on from (#4837),
    /// also when it failed otherwise since: the Resume dialog offers to start over instead. Left
    /// out when it has none.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    /// Whether its card offers Try again now (#2962): its timeout cancelled it after it made
    /// progress, so it can run again in this run, from its kept work, with twice the time (see
    /// [`retry_now`]). Left out when it doesn't.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub now: bool,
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
            let timed_out = TimedOut::of_error(error).filter(|_| step.availability.is_none());
            let timeout_secs = timed_out.as_ref().map(|timed_out| timed_out.timeout);
            // An automatic resume's timeout, and the one a resume is offered with.
            let doubled = timed_out.as_ref().map(TimedOut::doubled);
            let (kind, mode, next_timeout_secs, try_number) = match (&queued, &automatic) {
                (Some(queued), _) => {
                    let (mode, next) = match queued.ask.steps.get(&step.id) {
                        Some(GoOn::SendBack) => (RetryMode::SendBack, None),
                        Some(GoOn::Again {
                            timeout: Some(timeout),
                            ..
                        }) => (
                            RetryMode::Again,
                            timeout_secs.and(crate::plan::parse_timeout(timeout).ok()),
                        ),
                        _ => (RetryMode::Again, None),
                    };
                    (RetryKind::Queued, mode, next, None)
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
                run: id.to_owned(),
                waits_for: waits_for.clone(),
                mode,
                send_back: queued::send_back(&plan, step, &going.finished).unwrap_or_default(),
                time_factor: factor_of(next_timeout_secs, timeout_secs),
                timeout_secs,
                next_timeout_secs,
                automatic_n: try_number,
                automatic_of: try_number.map(|_| AUTO_TRIES),
                kept: step.runs_model()
                    && (going.retries.kept(&step.id)).is_some_and(|work| !work.none_kept),
                now: crate::plan::retry_now::eligible(
                    &plan,
                    &going.finished,
                    &going.retries,
                    &step.id,
                )
                .is_ok(),
            };
            Some((step.id.clone(), retry))
        })
        .collect()
}

/// Whether step `step` of run `run` can be tried again now, while the run goes on (#2962): the
/// timeout that cancelled it if so, else why not. Only a step its timeout cancelled after it
/// made progress can, and only while its run goes on.
pub fn retry_now(
    profile: &Profile,
    run: &str,
    step: &str,
) -> Result<TimedOut, crate::plan::NotEligible> {
    let going = queued::going(&profile.runs_in_progress_dir(), run)
        .ok_or(crate::plan::NotEligible::RunEnded)?;
    let plan = Plan::parse(&going.text).map_err(|_| crate::plan::NotEligible::RunEnded)?;
    crate::plan::retry_now::eligible(&plan, &going.finished, &going.retries, step)
}

/// How many times `cancelled` (the timeout that cancelled a step, in seconds) the timeout
/// `next` is, rounded and at least 1; 1 when either is unknown.
fn factor_of(next: Option<u64>, cancelled: Option<u64>) -> u64 {
    match (next, cancelled) {
        (Some(next), Some(cancelled)) if cancelled > 0 => {
            (next.saturating_add(cancelled / 2) / cancelled).max(1)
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

    /// Issue #2961: a failed step's retry says the timeout it runs again with, which its time
    /// factor only rounds: an automatic resume's twice the timeout that cancelled it, at most 7
    /// days, so less than twice a timeout of 5 days; or the timeout a queued resume asks, here
    /// half as much again.
    #[test]
    fn a_retry_says_the_timeout_it_runs_again_with() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let timed_out = |timeout: &str| {
            json!({
                "status": "failed",
                "error": format!("cancelled: it took longer than its timeout={timeout}"),
            })
        };
        let kept = json!({
            "run_id": "r1",
            "text": "a @w:app timeout=1h Do it\nb @w:app timeout=5d That too\nc @w:app Then this",
            "finished": { "a": timed_out("1h"), "b": timed_out("5d") },
        });
        std::fs::write(dir.join("1.json"), kept.to_string()).unwrap();
        let shown = |r: &Retry| (r.kind, r.next_timeout_secs, r.time_factor, r.run.clone());
        let retries = of_going(&profile, "r1");
        let automatic = |next, factor| (RetryKind::Automatic, Some(next), factor, "r1".into());
        assert_eq!(shown(&retries["a"]), automatic(2 * 3600, 2));
        assert_eq!(shown(&retries["b"]), automatic(7 * 86400, 1));

        std::fs::create_dir_all(profile.runs_dir().join("r1")).unwrap();
        let queued = json!({
            "run": "r1",
            "ask": { "steps": { "a": { "how": "again", "timeout": "90m" } } },
            "queued_unix": 1,
        });
        let file = profile.runs_dir().join("r1").join("queued-resume.json");
        std::fs::write(file, queued.to_string()).unwrap();
        let a = &of_going(&profile, "r1")["a"];
        assert_eq!(shown(a), (RetryKind::Queued, Some(90 * 60), 2, "r1".into()));
    }

    /// Issue #2962: only a step its timeout cancelled after it made progress can be tried
    /// again now, while its run goes on. A step whose checks failed didn't time out; one its
    /// timeout cancelled before it made an edit has no work to go on from, nor has one whose
    /// member kept none of its edits (#4837); and a run no longer going has ended. The one that
    /// can runs again with twice its timeout.
    #[test]
    fn a_step_whose_checks_failed_cant_be_tried_again_now() {
        use crate::plan::NotEligible;
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let timed_out = json!({
            "status": "failed",
            "peer": "w",
            "error": "cancelled: it took longer than its timeout=1h",
        });
        let checks = json!({
            "status": "failed",
            "peer": "w",
            "error": "checks failed: cargo test: 2 tests failed",
        });
        let made = json!({ "peer": "w", "task_id": 7, "edits": 3, "files": ["src/lib.rs"] });
        let kept = json!({
            "run_id": "r1",
            "text": "a @w:app timeout=1h Do it\nb @w:app timeout=1h That\n\
                     c @w:app timeout=1h This\nd @w:app Then\ne @w:app timeout=1h It",
            "finished": { "a": timed_out, "b": checks, "c": timed_out, "e": timed_out },
            "retries": { "cut": {
                "a": made,
                "b": made,
                "c": { "peer": "w", "task_id": 8, "edits": 0 },
                "e": { "peer": "w", "task_id": 9, "edits": 3, "none_kept": true },
            } },
        });
        std::fs::write(dir.join("1.json"), kept.to_string()).unwrap();
        let a = retry_now(&profile, "r1", "a").unwrap();
        assert_eq!((a.timeout, a.doubled()), (3600, 7200));
        // Issue #4837: a resume goes on from b's kept work all the same, so it may start over.
        let retries = of_going(&profile, "r1");
        let offers = |step: &str| (retries[step].now, retries[step].kept);
        assert_eq!(offers("a"), (true, true));
        assert_eq!(offers("b"), (false, true));
        assert_eq!(offers("c"), (false, false));
        assert_eq!(offers("e"), (false, false));
        assert_eq!(
            retry_now(&profile, "r1", "b").unwrap_err(),
            NotEligible::NotTimedOut
        );
        for step in ["c", "e"] {
            assert_eq!(
                retry_now(&profile, "r1", step).unwrap_err(),
                NotEligible::NoProgress
            );
        }
        assert_eq!(
            retry_now(&profile, "r1", "d").unwrap_err(),
            NotEligible::NotTimedOut
        );
        assert_eq!(
            retry_now(&profile, "r0", "a").unwrap_err(),
            NotEligible::RunEnded
        );
    }
}
