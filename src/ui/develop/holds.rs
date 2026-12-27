//! A lead holds a pull request's merge while it reviews it (#2339). Asked to review an open
//! pull request that a step of a plan running here will merge, the lead first holds the merge
//! with `hold_merge`, as Hold merge on the step's card does: a change like the others, asked
//! first unless the session acts on its own. The holds the leads took are kept in the profile's
//! `develop/holds.json`, each with its session, until one of these releases it:
//!
//! - the review is posted with no threads and asks for no changes ([`reviewed`]);
//! - after a review with threads, the step's next review round ends: it has addressed them
//!   ([`step_changed`]);
//! - the owner rejects the review ([`rejected`]), or deletes the session ([`session_deleted`]);
//! - before its review is posted, a turn of the session's ends with the review neither posted
//!   nor asked for ([`turn_ended`]), or the session is archived ([`archived`]): no review comes
//!   for it then, so a hold never outlasts the review it was taken for.
//!
//! A request for changes with no thread gets no review round (rounds act on threads): its hold
//! stays until a person releases it, or a later review finds nothing. Only the hold the lead
//! took is released: one that someone took after it was released stays. A hold whose step
//! ended is forgotten. The audit says who held and released each, and from where: the lead
//! tools, the owner's web UI, or what released it on its own (see [`Cause`]).
//!
//! `review_pull_request` reads its pull request's state when it runs (see [`closed`]): when the
//! pull request merged or closed meanwhile, nothing is posted, and the owner is offered to file
//! the review's findings as an issue instead ([`offer`]), even when the session acts on its own.
//! So they are when it ends while the review still waits for the owner's approval (see
//! [`end_request`]).

use super::github::PullState;
use super::*;
use crate::audit::MergeHoldFrom;
use crate::plan::StepState;
use crate::retro::RoundKind;
use crate::store::{FileLock, write_atomic_private};
use after::ItemState;

/// The tool that holds a merge.
pub(super) const TOOL: &str = "hold_merge";
/// The most characters of a pull request's title in the title of an issue its review's
/// findings are filed as (an issue's title has at most 256).
const MAX_PULL_TITLE: usize = 200;
/// The most characters of an issue a review's findings are filed as.
const MAX_ISSUE_CHARS: usize = 60_000;

/// `hold_merge`'s change: the merge of pull request `number` of `repo` (none: the session's
/// folder's) held for the lead's review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hold {
    pub(super) repo: Option<String>,
    pub(super) number: u64,
}

impl Hold {
    pub(super) fn parse(args: &Value) -> Result<Self> {
        Ok(Self {
            repo: repo_arg(args)?.map(str::to_owned),
            number: number_arg(args)?,
        })
    }

    /// What it does, in plain words, after "I'd like to".
    pub(super) fn summary(&self) -> String {
        format!(
            "hold the merge of pull request {}#{} for the review",
            self.repo.as_deref().unwrap_or_default(),
            self.number
        )
    }
}

/// The pull request that `approval` no longer applies to, as it ended. Only requests about one
/// pull request: `close_issue` cites already merged work and `file_issue` can offer findings
/// from a closed pull request; neither targets the pull. A merge is what `run_plan_after` waits
/// for, so only a pull request closed without merging ends it: approved after the merge, its
/// plan starts at once (see [`after::keep`]).
pub(super) async fn ended_request(
    s: &Shared,
    folder: &str,
    approval: &Approval,
) -> Result<Option<PullState>> {
    let args = &approval.arguments;
    let number = match approval.tool.as_str() {
        TOOL | "review_pull_request" | "rerun_check" => number_arg(args)?,
        "run_plan_after" if !args["pull_request"].is_null() => {
            number_value(&args["pull_request"]).context("missing pull request number")?
        }
        _ => return Ok(None),
    };
    let pull = s
        .develop
        .github()
        .pull_request_state(&s.profile_now(), folder, repo_arg(args)?, number)
        .await?;
    let ends = match pull.state {
        ItemState::ClosedUnmerged => true,
        ItemState::Merged => approval.tool != "run_plan_after",
        _ => false,
    };
    Ok(ends.then_some(pull))
}

/// The caller has claimed the request. Recheck its identity under the session lock:
/// another check or the owner may have settled it while GitHub was answering. A review's
/// findings are offered as an issue instead, as the session's next request (see [`offer`]).
pub(super) fn end_request(
    s: &AppState,
    session: &str,
    approval: &Approval,
    pull: &PullState,
) -> Result<Option<(Session, String)>> {
    let effect = match approval.tool.as_str() {
        TOOL => "nothing to hold",
        "review_pull_request" => "no review posted",
        "rerun_check" => "no check re-run",
        "run_plan_after" => "no plan kept or started",
        _ => bail!("this request isn't about a pull request"),
    };
    let mut reason = format!(
        "{}#{} {} before you answered: {effect}.",
        pull.repo,
        pull.number,
        ended(pull, None)
    );
    let instead = match Change::asked(&approval.tool, &approval.arguments) {
        Ok(Change::ReviewPullRequest { review, .. }) => Some(offer(&Closed {
            pull: pull.clone(),
            review,
        })),
        _ => None,
    };
    let saved = Sessions::of(&s.info.profile).update(session, |session| {
        let instead = instead.filter(|_| session.messages.len() < develop::MAX_MESSAGES);
        if instead.is_some() {
            reason.push_str(" Its findings are offered as an issue instead.");
        }
        let changed = session.end_request(&approval.id, &reason, now());
        let offered = changed && instead.is_some();
        if let Some(offer) = instead.filter(|_| changed) {
            session.answer(Message::asking(offer, Vec::new(), now()));
        }
        Ok((changed, offered))
    })?;
    let Some((session, (changed, offered))) = saved else {
        return Ok(None);
    };
    if changed {
        if approval.tool == "review_pull_request" {
            release_closed(s, &session.id, pull);
        }
        s.send(json!({ "type": "develop", "session": session.id }));
        // The owner answers the offer before the lead's next turn.
        if !offered {
            follow::after_turn(s, &session.id);
        }
    }
    Ok(Some((session, reason)))
}

/// Never claim an approval across the GitHub read: the owner can still answer it.
async fn check(s: &AppState, session: &mut Session) {
    let Some(approval) = session.waiting() else {
        return;
    };
    if s.develop.is_deciding(&approval.id) {
        return;
    }
    let id = approval.id.clone();
    let result = ended_request(s, &session.folder, approval)
        .await
        .and_then(|pull| {
            let Some(pull) = pull else { return Ok(None) };
            let Some(_claim) = s.develop.deciding(&approval.id) else {
                return Ok(None);
            };
            end_request(s, &session.id, approval, &pull)
        });
    match result {
        Ok(Some((saved, _))) => *session = saved,
        Ok(None) => check_problem(s, session, &id, None),
        Err(e) => {
            let problem = crate::redact::redact(&format!("{e:#}")).0;
            check_problem(s, session, &id, Some(problem));
        }
    }
}

/// Keeps on request `id` why its last check failed (none: it didn't). The feed says so once,
/// when the check starts failing: it runs again and again while the request waits.
fn check_problem(s: &Shared, session: &mut Session, id: &str, problem: Option<String>) {
    if session
        .waiting()
        .is_none_or(|approval| approval.problem == problem)
    {
        return;
    }
    let saved = Sessions::of(&s.info.profile).update(&session.id, |session| {
        Ok(session.check_problem(id, problem.clone()))
    });
    let warn = |why: &str| {
        s.system(
            "warn",
            format!(
                "{LEAD}: couldn't check the request in session \"{}\": {why}",
                session.title
            ),
        );
    };
    match saved {
        Ok(Some((saved, started))) => {
            if started {
                warn(problem.as_deref().unwrap_or_default());
            }
            s.send(json!({ "type": "develop", "session": saved.id }));
            *session = saved;
        }
        Ok(None) => {}
        Err(e) => warn(&format!("{e:#}")),
    }
}

/// Checks the requests `sessions` wait on.
pub(super) async fn check_all(s: &AppState, sessions: &mut [Session]) {
    for batch in sessions.chunks_mut(4) {
        futures_util::future::join_all(batch.iter_mut().map(|session| check(s, session))).await;
    }
}

/// A merge a lead held for its review, as `develop/holds.json` keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    /// The lead session that holds it.
    session: String,
    /// The pull request: its repository (`owner/name`), number and address.
    repo: String,
    number: u64,
    url: String,
    /// The run whose step merges it, and the step.
    run: String,
    step: String,
    /// The plan's hold as its pauses keep it: who took it, and when (in seconds). Only that
    /// hold is released.
    by: String,
    at: u64,
    /// Its review was posted: what that left to address holds it now, not a turn's end.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reviewed: bool,
    /// Its review was posted with threads: the step's next review round releases it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    for_round: bool,
}

impl Held {
    /// Whether it is session `session`'s hold of pull request `number` of `repo`.
    fn of(&self, session: &str, repo: &str, number: u64) -> bool {
        self.session == session && self.number == number && self.repo.eq_ignore_ascii_case(repo)
    }

    /// Whether request `approval` of its session's is for a review of its pull request (whose
    /// repository is the session's folder's when it names none).
    fn reviewed_by(&self, approval: &Approval) -> bool {
        let args = &approval.arguments;
        let (Ok(number), Ok(repo)) = (number_arg(args), repo_arg(args)) else {
            return false;
        };
        approval.tool == "review_pull_request"
            && self.number == number
            && repo.is_none_or(|repo| self.repo.eq_ignore_ascii_case(repo))
    }
}

/// What released a lead's merge hold, as its audit record and the activity say who released
/// it and from where (#2339).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// Its review, posted with nothing left to address.
    Reviewed,
    /// Its review found the pull request merged or closed.
    Closed,
    /// The end of the step's review round, which addressed the review's threads.
    Round,
    /// A turn of the session's ended with the review neither posted nor asked for.
    TurnEnded,
    /// The session was archived before the review was posted.
    Archived,
    /// The owner rejected the review.
    Rejected,
    /// The owner deleted the session.
    Deleted,
}

impl Cause {
    /// Who released `held`, and from where: the lead tools for what the lead did, the web UI
    /// for what the owner did there, and no place for what released it on its own.
    fn said(self, held: &Held) -> (String, Option<MergeHoldFrom>) {
        let lead = &held.by;
        match self {
            Self::Reviewed => (lead.clone(), Some(MergeHoldFrom::Lead)),
            Self::Closed => (
                format!("{lead} (its pull request closed before the review)"),
                Some(MergeHoldFrom::Lead),
            ),
            Self::Round => (
                format!("{lead} (step {}'s review round ended)", held.step),
                None,
            ),
            Self::TurnEnded => (format!("{lead} (its turn ended without the review)"), None),
            Self::Archived => (
                format!("{lead} (its session was archived without the review)"),
                None,
            ),
            Self::Rejected => (
                format!("you (rejecting {lead}'s review)"),
                Some(MergeHoldFrom::WebUi),
            ),
            Self::Deleted => (format!("you (deleting {lead})"), Some(MergeHoldFrom::WebUi)),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Holds {
    #[serde(default)]
    holds: Vec<Held>,
}

/// Where the leads' holds are kept: beside the lead sessions.
fn holds_path(profile: &Profile) -> std::path::PathBuf {
    profile.dir.join("develop").join("holds.json")
}

fn read(path: &std::path::Path) -> Result<Vec<Held>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Holds>(&bytes)
            .map(|kept| kept.holds)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Changes the holds with `change` under their file's lock, and saves them if it changed them.
fn change<T>(profile: &Profile, change: impl FnOnce(&mut Vec<Held>) -> T) -> Result<T> {
    let path = holds_path(profile);
    let _lock = FileLock::acquire(&path)?;
    let mut holds = read(&path)?;
    let before = holds.clone();
    let changed = change(&mut holds);
    if holds != before {
        write_atomic_private(&path, &serde_json::to_vec(&Holds { holds })?)?;
    }
    Ok(changed)
}

/// Whether none of the kept holds is one `pick` picks, as read without the lock: most changes
/// concern none, and only those that do take it. Holds that can't be read may be picked.
fn none_picked(profile: &Profile, pick: impl Fn(&Held) -> bool) -> bool {
    read(&holds_path(profile)).is_ok_and(|kept| !kept.iter().any(pick))
}

/// Takes the holds `pick` picks out of those kept. Where they can't be read or saved, the feed
/// says so.
fn take(s: &Shared, pick: impl Fn(&Held) -> bool) -> Vec<Held> {
    let profile = &s.info.profile;
    if none_picked(profile, &pick) {
        return Vec::new();
    }
    let taken = change(profile, |holds| {
        let (taken, kept): (Vec<Held>, Vec<Held>) =
            std::mem::take(holds).into_iter().partition(&pick);
        *holds = kept;
        taken
    });
    taken.unwrap_or_else(|e| {
        warn(s, &e);
        Vec::new()
    })
}

/// Says in the feed that the leads' holds couldn't be read or saved, and why.
fn warn(s: &Shared, e: &anyhow::Error) {
    s.system(
        "warn",
        format!("{LEAD}: the merge holds lead sessions took couldn't be read or saved: {e:#}"),
    );
}

/// The pull request a hold is for, and the step of a plan running here that merges it.
pub(super) struct Found {
    pull: PullState,
    plan: u64,
    run: String,
    step: String,
}

/// Keep GitHub's answer when an approval races the merge, rather than leaving a retry.
#[derive(Debug)]
pub(super) struct NoMerge(pub(super) PullState);

impl std::fmt::Display for NoMerge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pull = &self.0;
        write!(
            f,
            "pull request {}#{} {}: there is no merge to hold",
            pull.repo,
            pull.number,
            ended(pull, Some(now()))
        )
    }
}

impl std::error::Error for NoMerge {}

/// Pull request `hold` names, as `hold_merge` would hold it for session `origin`: refused
/// unless it is open, a pull request step of a plan running here merges it, and its merge
/// isn't held already.
pub(super) async fn holdable(s: &Shared, origin: &Origin, hold: &Hold) -> Result<Found> {
    let pull = s
        .develop
        .github()
        .pull_request_state(
            &s.profile_now(),
            &origin.folder,
            hold.repo.as_deref(),
            hold.number,
        )
        .await?;
    if pull.state != ItemState::Open {
        return Err(NoMerge(pull).into());
    }
    let named = format!("{}#{}", pull.repo, pull.number);
    let (plan, run, step) = merging_step(s, &pull).with_context(|| {
        format!(
            "no plan running here merges pull request {named}, so nothing would merge it while \
             you review it: review it as it is"
        )
    })?;
    if let Some(held) = merge_hold(s, plan, &step) {
        bail!(
            "the merge of pull request {named} (step {step} of plan {plan}) is held already, by \
             {}: review it, and that hold stays as it is",
            held.by
        );
    }
    Ok(Found {
        pull,
        plan,
        run,
        step,
    })
}

/// The plan running here, its run and its pull request step that merges `pull`, if one does.
fn merging_step(s: &Shared, pull: &PullState) -> Option<(u64, String, String)> {
    let runs: HashMap<u64, String> = s
        .plans
        .lock()
        .unwrap()
        .iter()
        .map(|(plan, control)| (*plan, control.run.clone()))
        .collect();
    let tasks = s.tasks.lock().unwrap();
    tasks
        .iter()
        .filter(|t| t.pull_request && t.finished_ms.is_none())
        .find_map(|t| {
            let (plan, step, opened) = (t.plan?, t.step.as_ref()?, t.pull.as_ref()?);
            let (_, slug) = opened.repository()?;
            if opened.number != pull.number || !slug.eq_ignore_ascii_case(&pull.repo) {
                return None;
            }
            Some((plan, runs.get(&plan)?.clone(), step.clone()))
        })
}

/// Who held step `step` of plan `plan`'s merge, and when, if it is held.
fn merge_hold(s: &Shared, plan: u64, step: &str) -> Option<crate::plan::Pause> {
    s.plans.lock().unwrap().get(&plan)?.pauses.merge_hold(step)
}

/// Holds the merge `hold` names for session `origin` (see [`holdable`]), as Hold merge does,
/// and keeps the hold, so that the review or what ends it releases it: the plan it is in, and
/// what was done.
pub(super) async fn carry_out(
    s: &Arc<Shared>,
    origin: &Origin,
    hold: &Hold,
) -> (Option<u64>, Result<Done>) {
    let Found {
        pull,
        plan,
        run,
        step,
    } = match holdable(s, origin, hold).await {
        Ok(found) => found,
        Err(e) => return (None, Err(e)),
    };
    let by = origin.by();
    let lead = MergeHoldFrom::Lead;
    let held = crate::ui::plan_controls::hold_merge(s, plan, &step, false, &by, lead);
    let message = match held {
        Ok(message) => message,
        Err(refused) => return (Some(plan), Err(upkeep::refusal(refused))),
    };
    let at = merge_hold(s, plan, &step).map_or(0, |pause| pause.at);
    let kept = Held {
        session: origin.session.clone(),
        repo: pull.repo.clone(),
        number: pull.number,
        url: pull.url.clone(),
        run,
        step: step.clone(),
        by: by.clone(),
        at,
        reviewed: false,
        for_round: false,
    };
    let noted = change(&s.info.profile, |holds| {
        // The step wasn't held: what was kept of it before was released since.
        holds.retain(|h| !(h.run == kept.run && h.step == kept.step));
        holds.push(kept);
    });
    if let Err(e) = noted {
        // Nothing would release a hold that isn't kept.
        let undone = crate::ui::plan_controls::hold_merge(s, plan, &step, true, &by, lead);
        let then = match undone {
            Ok(_) => "so it was released",
            Err(_) => "and releasing it failed too: release it on its step's card",
        };
        return (
            Some(plan),
            Err(e.context(format!("couldn't keep the hold, {then}"))),
        );
    }
    let named = format!("{}#{}", pull.repo, pull.number);
    let done = Done {
        text: format!(
            "held the merge of pull request {named} (step {step} of plan {plan}) for the review"
        ),
        result: json!({
            "repo": pull.repo,
            "number": pull.number,
            "url": pull.url,
            "plan": plan,
            "step": step,
            "held": true,
            "message": message,
        }),
    };
    (Some(plan), Ok(done))
}

/// The plan running here whose step `held` names, while the step's merge hold is still the
/// one the lead took.
fn ours(s: &Shared, held: &Held) -> Option<u64> {
    let plans = s.plans.lock().unwrap();
    let (plan, control) = plans.iter().find(|(_, control)| control.run == held.run)?;
    let pause = control.pauses.merge_hold(&held.step)?;
    (pause.by == held.by && pause.at == held.at).then_some(*plan)
}

/// Releases `held` as Release hold does, as `cause` released it (see [`Cause::said`]), if its
/// plan still holds it so: whether it did. One whose step ended has nothing to release.
fn release(s: &Shared, held: &Held, cause: Cause) -> bool {
    let Some(plan) = ours(s, held) else {
        return false;
    };
    let (by, from) = cause.said(held);
    crate::ui::plan_controls::hold_merge_from(s, plan, &held.step, true, &by, from).is_ok()
}

/// What a posted review leaves to address before its merge may go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Findings {
    /// No threads and no request for changes.
    Nothing,
    /// Review threads, which the step's next review round addresses.
    Threads,
    /// A request for changes with no thread, which no review round addresses.
    Changes,
}

impl Findings {
    pub(super) fn of(review: &Review) -> Self {
        if !review.comments.is_empty() {
            Self::Threads
        } else if review.changes {
            Self::Changes
        } else {
            Self::Nothing
        }
    }
}

/// What became of a merge hold once the review it was taken for was posted.
pub(super) enum Reviewed {
    Released,
    /// It stays held on step `step`: until its next review round ends after threads, else
    /// until a person releases it or a later review finds nothing.
    Kept {
        step: String,
    },
}

/// Session `origin` posted its review of pull request `number` of `repo`, leaving `findings`:
/// with none, the merge hold it took for it is released; after threads the hold is left for
/// the step's next review round, which releases it once it has addressed them; after a request
/// for changes with no thread, which no round addresses, for a person to release, or a later
/// review that finds nothing. What became of the hold, if the session held it.
pub(super) fn reviewed(
    s: &Shared,
    origin: &Origin,
    repo: &str,
    number: u64,
    findings: Findings,
) -> Option<Reviewed> {
    let mine = |h: &Held| h.of(&origin.session, repo, number);
    if none_picked(&s.info.profile, mine) {
        return None;
    }
    if findings == Findings::Nothing {
        let taken = take(s, mine);
        let released = taken
            .iter()
            .filter(|held| release(s, held, Cause::Reviewed))
            .count();
        return (released > 0).then_some(Reviewed::Released);
    }
    let left = change(&s.info.profile, |holds| {
        // One released meanwhile has nothing left to hold.
        holds.retain(|h| !mine(h) || ours(s, h).is_some());
        let mut step = None;
        for held in holds.iter_mut().filter(|h| mine(h)) {
            held.reviewed = true;
            held.for_round = findings == Findings::Threads;
            step = Some(held.step.clone());
        }
        step
    });
    match left {
        Ok(step) => step.map(|step| Reviewed::Kept { step }),
        Err(e) => {
            warn(s, &e);
            None
        }
    }
}

/// The owner rejected request `approval` of session `origin`: a review's rejection releases
/// the merge hold its session took for it. What to add to their answer, if it released one.
pub(super) fn rejected(s: &Shared, origin: &Origin, approval: &Approval) -> Option<&'static str> {
    if approval.tool != "review_pull_request" {
        return None;
    }
    let taken = take(s, |h| {
        h.session == origin.session && h.reviewed_by(approval)
    });
    let released = taken
        .iter()
        .filter(|held| release(s, held, Cause::Rejected))
        .count();
    (released > 0).then_some(" The merge hold you took for it is released.")
}

/// Session `id` was deleted: the merge holds it took are released.
pub(super) fn session_deleted(s: &Shared, id: &str) {
    for held in take(s, |h| h.session == id) {
        release(s, &held, Cause::Deleted);
    }
}

/// A turn of session `session` ended, however it ended (answered, failed, ran out of time or
/// was cancelled), or the turn the owner's answer was to start didn't: the holds it took for a
/// review that it neither posted nor asks the owner to approve now are released, since no
/// review comes for them (a hold the owner approves starts the turn that reviews). A hold its
/// review was posted for stays for what that left to address (see [`reviewed`]).
pub(super) fn turn_ended(s: &Shared, session: &Session) {
    // Another turn of the session's runs now: its own end sees to the holds.
    if s.develop
        .turns()
        .get(&session.id)
        .is_some_and(|turn| !turn.finishing)
    {
        return;
    }
    let asked = session.waiting();
    let stale = |h: &Held| {
        h.session == session.id && !h.reviewed && !asked.is_some_and(|a| h.reviewed_by(a))
    };
    for held in take(s, stale) {
        release(s, &held, Cause::TurnEnded);
    }
}

/// Session `id` was archived: the holds it took for a review that wasn't posted are released,
/// as no turn of its reviews while it is archived. A hold its review was posted for stays for
/// what that left to address (see [`reviewed`]).
pub(super) fn archived(s: &Shared, id: &str) {
    for held in take(s, |h| h.session == id && !h.reviewed) {
        release(s, &held, Cause::Archived);
    }
}

/// Step `step` of run `run` is in `state` now: the end of its review round releases the holds
/// left for it after a review with threads (see [`reviewed`]), and once the step has ended its
/// holds are forgotten.
pub(super) fn step_changed(s: &Shared, run: &str, step: &str, state: &StepState) {
    let round_ended = matches!(
        state,
        StepState::Running { progress: Some(progress), .. }
            if progress.pull_round.as_ref().is_some_and(|round| round.kind == RoundKind::Review)
    );
    let ended = state.finished();
    if !round_ended && !ended {
        return;
    }
    let taken = take(s, |h| {
        h.run == run && h.step == step && (ended || h.for_round)
    });
    if round_ended {
        for held in &taken {
            release(s, held, Cause::Round);
        }
    }
}

/// A review that wasn't posted: its pull request merged or closed meanwhile (#2339).
#[derive(Debug, Clone)]
pub(super) struct Closed {
    pub(super) pull: PullState,
    pub(super) review: Review,
}

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pull request {}#{} {}, before the review was posted",
            self.pull.repo,
            self.pull.number,
            ended(&self.pull, Some(now()))
        )
    }
}

impl std::error::Error for Closed {}

/// How pull request `pull` ended, in words: "merged at 2026-12-12 19:09:31 UTC", with how long
/// ago as of `now_ms` ("(6 minutes ago)"), or "closed without merging"; without the time when
/// GitHub didn't say it.
fn ended(pull: &PullState, now_ms: Option<u64>) -> String {
    let how = if pull.state == ItemState::Merged {
        "merged"
    } else {
        "closed without merging"
    };
    let Some(at) = pull.closed_ms else {
        return how.to_owned();
    };
    let ago = now_ms.map(|now| {
        format!(
            " ({})",
            crate::github::clones::ago(now.saturating_sub(at) / 1000)
        )
    });
    format!(
        "{how} at {} UTC{}",
        crate::runs::utc(at / 1000),
        ago.unwrap_or_default()
    )
}

/// Review `review` of pull request `repo` (none: `origin`'s folder's), as GitHub says its pull
/// request is now: [`Closed`] when it merged or closed, none while it is open. A merge hold its
/// session took for it is released: there is nothing left to merge.
pub(super) async fn closed(
    s: &Shared,
    origin: &Origin,
    repo: Option<&str>,
    review: &Review,
) -> Result<Option<Closed>> {
    let pull = s
        .develop
        .github()
        .pull_request_state(&s.profile_now(), &origin.folder, repo, review.number)
        .await?;
    if pull.state == ItemState::Open {
        return Ok(None);
    }
    release_closed(s, &origin.session, &pull);
    Ok(Some(Closed {
        pull,
        review: review.clone(),
    }))
}

fn release_closed(s: &Shared, session: &str, pull: &PullState) {
    for held in take(s, |h| h.of(session, &pull.repo, pull.number)) {
        release(s, &held, Cause::Closed);
    }
}

/// The request that offers the owner to file the findings of `closed`'s review as an issue
/// instead of posting it (`file_issue`): its title and body hold the review, and `instead_of`
/// says which pull request it was for and how and when that ended, as its card shows it.
pub(super) fn offer(closed: &Closed) -> Approval {
    let Closed { pull, review } = closed;
    let named = format!("{}#{}", pull.repo, pull.number);
    let pull_title: String = pull.title.trim().chars().take(MAX_PULL_TITLE).collect();
    let title = if pull_title.is_empty() {
        format!("Review findings on {named}")
    } else {
        format!("Review findings on {named}: {pull_title}")
    };
    let (kind, a_kind) = if review.changes {
        ("bug", "a bug")
    } else {
        ("task", "a task")
    };
    let merged = pull.state == ItemState::Merged;
    let how = if merged {
        "merged"
    } else {
        "closed without merging"
    };
    Approval {
        id: develop::new_id(),
        tool: "file_issue".to_owned(),
        arguments: json!({
            "title": title,
            "body": findings(closed),
            "kind": kind,
            "instead_of": {
                "repo": pull.repo,
                "number": pull.number,
                "url": pull.url,
                "state": if merged { "merged" } else { "closed" },
                "at_ms": pull.closed_ms,
            },
        }),
        summary: format!(
            "file the review's findings as {a_kind} issue \"{title}\" instead, as pull request \
             {named} {how} before the review was posted"
        ),
        state: Decision::Waiting,
        why: None,
        note: None,
        outcome: None,
        decided_ms: None,
        error: None,
        problem: None,
    }
}

/// The body of the issue `closed`'s review findings are filed as: where they come from, the
/// review's text, then each comment on lines with the lines it is about.
fn findings(closed: &Closed) -> String {
    let Closed { pull, review } = closed;
    let named = format!("{}#{}", pull.repo, pull.number);
    let link = if pull.url.is_empty() {
        named
    } else {
        format!("[{named}]({})", pull.url)
    };
    let mut body = format!(
        "Pull request {link} {}, before a lead's review of it was posted, so the review's \
         findings are filed here instead.\n\n## The review\n\n{}\n",
        ended(pull, None),
        review.body
    );
    for comment in &review.comments {
        let lines = match comment.start_line {
            Some(start) => format!("lines {start} to {}", comment.line),
            None => format!("line {}", comment.line),
        };
        let side = if comment.side == "LEFT" {
            ", as it was before the change"
        } else {
            ""
        };
        body.push_str(&format!(
            "\n### `{}`, {lines}{side}\n\n{}\n",
            comment.path, comment.body
        ));
    }
    body.push_str("\nDone when: each finding is fixed, or answered with why it stands.");
    develop::cut(&body, MAX_ISSUE_CHARS)
}

/// The tool as the lead's model sees it.
pub(super) fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Hold the merge of an open pull request that a step of a plan running \
                        here will merge, as Hold merge on its step's card does: the step keeps \
                        it ready, and the boss doesn't merge it while you review it. Asked to \
                        review such a pull request, call this first. Your review then releases \
                        the hold once posted with no threads and no request for changes; one \
                        with threads leaves it held until the step's next review round has \
                        addressed them. Put each finding in a line comment: no round addresses \
                        a request for changes with none, so its hold stays until the owner \
                        releases it, or your next review finds nothing. The owner rejecting \
                        the review, or deleting this session, releases it too. Post the review, \
                        or ask the owner to approve it, before your turn ends (while the session \
                        asks first, the turn the owner's approval of the hold starts): a turn \
                        that ends with neither releases the hold, as does archiving this \
                        session, so hold it again to review it later. A pull request no running \
                        step merges, or one held already, is refused: review it as it is. It is \
                        a change: unless this session lets you act on your own, it asks the \
                        owner first and ends your turn.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "number": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "The pull request's number.",
                },
                "repo": {
                    "type": "string",
                    "description": "The pull request's repository as owner/name (a linked \
                                    one); leave it out for this session's folder.",
                },
            },
            "required": ["number"],
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::kept::ArchiveBody;
    use super::super::tests::{
        Fixture, approve_asked, fixture, plan_running_here, request_of, save_asked, tools_of,
        use_tool,
    };
    use super::*;
    use crate::audit::AuditRecord;
    use crate::plan::RunPauses;
    use crate::protocol::Progress;
    use crate::pulls::retry::PullRef;
    use crate::retro::PullRound;

    const TITLE: &str = "Review findings on acme/app#12: Export orders as CSV";

    /// Pull request #12 of acme/app, as its step knows it.
    fn twelve() -> PullRef {
        PullRef {
            number: 12,
            url: "https://github.com/acme/app/pull/12".to_owned(),
        }
    }

    /// Plan 5 running here (run run-5), whose pull request step ship (task 76) opened acme/app's
    /// pull request #12 and will merge it: the plan's pauses.
    fn merging_twelve(f: &Fixture) -> RunPauses {
        let s = f.shared();
        let (pauses, _) = plan_running_here(
            &s,
            5,
            "build @worker:app Build it\nship after build pr @worker:app",
            &[("build", 75, "worker:app"), ("ship", 76, "worker:app")],
        );
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 76) {
            t.status = "running";
            t.pull_request = true;
            t.pull = Some(twelve());
            t.run = Some("run-5".to_owned());
        }
        pauses
    }

    /// Pull request `number` of acme/app, as GitHub says it is: `state`, `minutes` ago; when.
    fn ended_pull(f: &Fixture, number: u64, state: ItemState, minutes: u64) -> u64 {
        let at = now() - minutes * 60_000;
        let pull = PullState {
            repo: "acme/app".to_owned(),
            number,
            url: format!("https://github.com/acme/app/pull/{number}"),
            title: "Export orders as CSV".to_owned(),
            state,
            closed_ms: Some(at),
        };
        f.github.pulls.lock().unwrap().insert(number, pull);
        at
    }

    /// Session `id`'s lead, as the merge holds it takes name it.
    fn lead_of(f: &Fixture, id: &str) -> String {
        let session = Sessions::of(&f.server.shared.info.profile).get(id);
        format!("lead session \"{}\"", session.unwrap().unwrap().title)
    }

    /// The holds kept, as `develop/holds.json` has them.
    fn kept(f: &Fixture) -> Vec<Held> {
        read(&holds_path(&f.server.shared.info.profile)).unwrap()
    }

    /// The merge holds and releases the audit says, in words, oldest first.
    fn audited_holds(f: &Fixture) -> Vec<String> {
        AuditLog::read_records(&f.server.shared.info.profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some(hold.text()),
                _ => None,
            })
            .collect()
    }

    /// Step ship once `round` on its pull request ended.
    fn round_ended(round: PullRound) -> StepState {
        StepState::Running {
            peer: "worker".to_owned(),
            progress: Some(Progress {
                pull: Some(twelve()),
                pull_round: Some(round),
                ..Default::default()
            }),
        }
    }

    /// Saves the request for approval `tools`' turn made (to hold a merge), and approves it as
    /// the owner does: the turn that starts asks the owner to approve `review`, which keeps the
    /// merge held while they read it. What came of the approval, and the review's request.
    async fn approve_then_review(
        f: &Fixture,
        tools: &ToolSession,
        review: Value,
    ) -> (Value, String) {
        let (request, messages) = save_asked(f, tools);
        f.script(vec![vec![("review_pull_request", review)]]);
        let reply = f.answer(&request, true, None).await.unwrap();
        assert!(reply.get("next_turn").is_none(), "{reply}");
        let session = f.messages(&tools.session, messages + 2).await;
        (reply, request_of(&session))
    }

    async fn waiting_hold(f: &Fixture) -> (String, String, RunPauses) {
        let pauses = merging_twelve(f);
        let id = f.session().await;
        f.script(vec![vec![(TOOL, json!({ "number": 12 }))]]);
        let _ = f.ask(&id, "Hold #12 for review").await.unwrap();
        let request = request_of(&f.messages(&id, 2).await);
        (id, request, pauses)
    }

    #[tokio::test]
    async fn a_merge_ends_the_waiting_hold_and_clears_the_session_list_badge() {
        let f = fixture(false).await;
        let (id, request, pauses) = waiting_hold(&f).await;
        let Json(before) = list(State(f.shared())).await.unwrap();
        assert_eq!(before["sessions"][0]["state"], "waiting");
        let at = ended_pull(&f, 12, ItemState::Merged, 6);
        after::check(&f.shared()).await;
        let Json(after) = list(State(f.shared())).await.unwrap();
        assert_eq!(after["sessions"][0]["state"], "idle");
        assert_eq!(after["sessions"][0]["waiting"], false);
        let reason = format!(
            "acme/app#12 merged at {} UTC before you answered: nothing to hold.",
            crate::runs::utc(at / 1000)
        );
        let session = f.messages(&id, 2).await;
        assert!(session["waiting"].is_null());
        let card = &session["messages"][1]["approval"];
        assert_eq!(card["state"], "ended");
        assert_eq!(card["outcome"], reason);
        assert!(card["decided_ms"].is_number());
        assert_eq!(session["messages"].as_array().unwrap().len(), 2);
        let late = f.answer(&request, true, None).await.unwrap();
        assert_eq!(late["ended"], true);
        assert_eq!(late["outcome"], reason);
        assert_eq!(late["session"]["messages"][1]["approval"], *card);
        assert!(late["session"]["waiting"].is_null());
        assert!(pauses.merge_hold("ship").is_none());
        assert!(kept(&f).is_empty());
        f.agent.shutdown().await;
    }

    /// The list, a session, a page of it, one of its messages and a search show the sessions as
    /// saved, without asking GitHub; the periodic check ends the requests.
    #[tokio::test]
    async fn session_reads_never_ask_github_and_the_periodic_check_ends_the_requests() {
        let f = fixture(false).await;
        let s = f.shared();
        let mut ids = Vec::new();
        // More than one batch of checks.
        for _ in 0..5 {
            let id = f.session().await;
            f.script(vec![vec![(
                "review_pull_request",
                json!({ "number": 12, "body": "Checked the change." }),
            )]]);
            let _ = f.ask(&id, "Review #12").await.unwrap();
            request_of(&f.messages(&id, 2).await);
            ids.push(id);
        }
        ended_pull(&f, 12, ItemState::Merged, 1);
        let asked = || f.github.pulls_asked.load(Ordering::SeqCst);
        let before = asked();
        let query = super::super::kept::SearchQuery {
            q: "Review #12".to_owned(),
        };
        let Json(listed) = list(State(s.clone())).await.unwrap();
        let Json(whole) = get(State(s.clone()), Path(ids[0].clone())).await.unwrap();
        let path = format!("/api/develop/sessions/{}?limit=1", ids[0]);
        let (_, _, page) = crate::ui::pages::http_get(&s, &path, None).await;
        let path = format!("/api/develop/sessions/{}/messages/1", ids[0]);
        let (_, _, message) = crate::ui::pages::http_get(&s, &path, None).await;
        let Json(found) = search(State(s.clone()), axum::extract::Query(query))
            .await
            .unwrap();
        let listed = listed["sessions"].as_array().unwrap();
        assert_eq!(listed.len(), 5);
        assert!(listed.iter().all(|session| session["state"] == "waiting"));
        assert!(whole["waiting"].is_object());
        assert!(page["waiting"].is_object());
        assert_eq!(message["approval"]["state"], "waiting");
        let found = found["found"].as_array().unwrap();
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|hit| hit["session"]["state"] == "waiting"));
        assert_eq!(asked(), before, "no read asked GitHub");

        after::check(&s).await;
        assert_eq!(asked(), before + 5);
        for id in &ids {
            let session = find(&s, id).unwrap();
            let review = session.messages[1].approval.as_ref().unwrap();
            assert_eq!(review.state, Decision::Ended);
        }
        f.agent.shutdown().await;
    }

    /// A check that keeps failing leaves the request waiting with the error, which the feed
    /// says once; it goes once a check works, and is said again when they start failing again.
    #[tokio::test]
    async fn a_failing_check_is_kept_on_the_request_and_warned_of_once() {
        let f = fixture(false).await;
        let (id, request, _) = waiting_hold(&f).await;
        let s = f.shared();
        let fail = |why: Option<&str>| {
            *f.github.pulls_fail.lock().unwrap() = why.map(str::to_owned);
        };
        let warned = || {
            f.feed()
                .iter()
                .filter(|line| line.contains("couldn't check the request"))
                .count()
        };
        fail(Some("the token expired"));
        for _ in 0..3 {
            after::check(&s).await;
            let _ = list(State(s.clone())).await.unwrap();
        }
        let Json(page) = get(State(s.clone()), Path(id.clone())).await.unwrap();
        assert_eq!(page["waiting"]["id"], request);
        assert_eq!(page["waiting"]["problem"], "the token expired");
        assert_eq!(warned(), 1, "{:?}", f.feed());

        fail(Some("the machine is offline"));
        after::check(&s).await;
        let kept = find(&s, &id).unwrap().waiting().unwrap().problem.clone();
        assert_eq!(kept.as_deref(), Some("the machine is offline"));
        assert_eq!(warned(), 1, "it was failing already");

        fail(None);
        after::check(&s).await;
        assert_eq!(find(&s, &id).unwrap().waiting().unwrap().problem, None);
        fail(Some("the token expired"));
        after::check(&s).await;
        assert_eq!(warned(), 2);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn approving_a_hold_after_the_merge_ends_it_without_a_hold_or_retry() {
        let f = fixture(false).await;
        let (id, request, pauses) = waiting_hold(&f).await;
        let at = ended_pull(&f, 12, ItemState::Merged, 1);
        // Still open at the approval check, merged when holdable checks before taking it.
        *f.github.open_once.lock().unwrap() = Some(12);
        let reply = decide(&f.shared(), &request, Answer::Approve(None))
            .await
            .unwrap();
        assert_eq!(reply["ended"], true);
        let reason = format!(
            "acme/app#12 merged at {} UTC before you answered: nothing to hold.",
            crate::runs::utc(at / 1000)
        );
        assert_eq!(reply["outcome"], reason);
        assert!(reply["session"]["waiting"].is_null());
        assert_eq!(
            reply["session"]["messages"][1]["approval"]["state"],
            "ended"
        );
        assert!(pauses.merge_hold("ship").is_none());
        assert!(kept(&f).is_empty());
        assert!(audited_holds(&f).is_empty());
        f.script(vec![vec![]]);
        let _ = f.ask(&id, "Did you hold it?").await.unwrap();
        f.messages(&id, 4).await;
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(prompt.contains(&reason));
        assert!(!prompt.contains("The owner answered your request"));
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn approve_returns_the_merge_reason_instead_of_starting_a_hold() {
        let f = fixture(false).await;
        let (id, request, pauses) = waiting_hold(&f).await;
        let Json(page) = get(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(page["waiting"]["id"], request);
        let at = ended_pull(&f, 12, ItemState::Merged, 1);
        let body = super::super::routes::DecideBody {
            approve: true,
            note: None,
            decision: None,
        };
        let Json(reply) = approve(State(f.shared()), Path(request), Json(body))
            .await
            .unwrap();
        let reason = format!(
            "acme/app#12 merged at {} UTC before you answered: nothing to hold.",
            crate::runs::utc(at / 1000)
        );
        assert_eq!(reply["ended"], true);
        assert!(reply.get("approving").is_none());
        assert_eq!(reply["outcome"], reason);
        assert!(reply["session"]["waiting"].is_null());
        let saved = find(&f.shared(), &id).unwrap();
        assert_eq!(saved.messages.len(), 2);
        let card = saved.messages[1].approval.as_ref().unwrap();
        assert_eq!(card.state, Decision::Ended);
        assert_eq!(card.outcome.as_deref(), Some(reason.as_str()));
        assert!(pauses.merge_hold("ship").is_none());
        assert!(kept(&f).is_empty());
        assert!(audited_holds(&f).is_empty());
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn approving_an_already_closed_review_ends_it_and_offers_its_findings_as_an_issue() {
        let f = fixture(false).await;
        let (id, request, pauses) = waiting_hold(&f).await;
        let finding = "Say what the flag does.";
        f.script(vec![vec![(
            "review_pull_request",
            json!({
                "number": 12,
                "body": "Checked the docs: one finding.",
                "comments": [{ "path": "README.md", "line": 3, "body": finding }],
            }),
        )]]);
        f.answer(&request, true, None).await.unwrap();
        let review = request_of(&f.messages(&id, 4).await);
        assert!(pauses.merge_hold("ship").is_some());
        let at = ended_pull(&f, 12, ItemState::ClosedUnmerged, 1);
        let reply = f.answer(&review, true, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            format!(
                "acme/app#12 closed without merging at {} UTC before you answered: no review \
                 posted. Its findings are offered as an issue instead.",
                crate::runs::utc(at / 1000)
            )
        );
        assert_eq!(
            reply["session"]["messages"][3]["approval"]["state"],
            "ended"
        );
        let offer = &reply["session"]["waiting"];
        assert_eq!(offer["tool"], "file_issue");
        assert_eq!(offer["arguments"]["title"], TITLE);
        let body = offer["arguments"]["body"].as_str().unwrap();
        assert!(body.contains("Checked the docs: one finding."), "{body}");
        assert!(
            body.contains(&format!("### `README.md`, line 3\n\n{finding}\n")),
            "{body}"
        );
        assert!(pauses.merge_hold("ship").is_none());
        assert!(f.github.reviews.lock().unwrap().is_empty());
        assert!(f.github.filed.lock().unwrap().is_empty(), "it asks first");
        // Approving the stale card again makes no second offer.
        let again = f.answer(&review, true, None).await.unwrap();
        assert_eq!(again["outcome"], reply["outcome"]);
        assert_eq!(again["session"]["waiting"]["id"], offer["id"]);
        f.script(vec![vec![]]);
        let offer = offer["id"].as_str().unwrap();
        f.answer(offer, true, None).await.unwrap();
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        f.messages(&id, 7).await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn the_next_turn_hears_why_the_request_ended_without_an_owner_answer() {
        let f = fixture(false).await;
        let (id, _, _) = waiting_hold(&f).await;
        let at = ended_pull(&f, 12, ItemState::ClosedUnmerged, 3);
        after::check(&f.shared()).await;
        let session = find(&f.shared(), &id).unwrap();
        assert!(session.waiting().is_none());
        assert_eq!(session.messages.len(), 2);
        f.script(vec![vec![]]);
        let _ = f.ask(&id, "What happened?").await.unwrap();
        f.messages(&id, 4).await;
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(prompt.contains("Your approval request ended without an answer"));
        assert!(prompt.contains(&format!(
            "acme/app#12 closed without merging at {} UTC before you answered: nothing to hold.",
            crate::runs::utc(at / 1000)
        )));
        assert!(!prompt.contains("The owner answered your request"));
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_closed_pull_ends_a_waiting_review_and_releases_its_hold_without_posting() {
        let f = fixture(false).await;
        let (id, request, pauses) = waiting_hold(&f).await;
        f.script(vec![vec![(
            "review_pull_request",
            json!({ "number": 12, "body": "Checked the change." }),
        )]]);
        f.answer(&request, true, None).await.unwrap();
        let review = request_of(&f.messages(&id, 4).await);
        assert!(pauses.merge_hold("ship").is_some());
        ended_pull(&f, 12, ItemState::ClosedUnmerged, 1);
        after::check(&f.shared()).await;
        let path = format!("/api/develop/sessions/{id}?limit=2");
        let (_, _, page) = crate::ui::pages::http_get(&f.shared(), &path, None).await;
        let card = &page["messages"][1]["approval"];
        assert_eq!(card["id"], review);
        assert_eq!(card["state"], "ended");
        assert!(
            card["outcome"]
                .as_str()
                .unwrap()
                .contains("no review posted")
        );
        let offer = &page["messages"][0]["approval"];
        assert_eq!(offer["tool"], "file_issue");
        assert_eq!(page["waiting"]["id"], offer["id"]);
        // Its findings are offered once.
        after::check(&f.shared()).await;
        assert_eq!(find(&f.shared(), &id).unwrap().messages.len(), 5);
        assert!(pauses.merge_hold("ship").is_none());
        assert!(f.github.reviews.lock().unwrap().is_empty());
        f.agent.shutdown().await;
    }

    /// A merge is what `run_plan_after` waits for: its request keeps waiting, and approving it
    /// starts the plan. One whose pull request closed without merging ends.
    #[tokio::test]
    async fn a_merge_keeps_a_plan_request_waiting_and_approving_it_starts_the_plan() {
        let f = fixture(false).await;
        let plan = "ok approve @me Approve the release";
        let mut requests = Vec::new();
        for on in [
            json!({ "plan": plan, "pull_request": "#12" }),
            json!({ "plan": plan, "pull_request": 13 }),
            json!({ "plan": plan, "issue": 13 }),
        ] {
            let id = f.session().await;
            f.script(vec![vec![("run_plan_after", on)]]);
            let _ = f.ask(&id, "Release after it").await.unwrap();
            let request = request_of(&f.messages(&id, 2).await);
            requests.push((id, request));
        }
        ended_pull(&f, 12, ItemState::Merged, 1);
        ended_pull(&f, 13, ItemState::ClosedUnmerged, 1);
        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::PullRequest, 12), ItemState::Merged);
        after::check(&f.shared()).await;
        let [(merged, request), (closed, _), (issue, other)] = &requests[..] else {
            panic!("three requests");
        };
        assert_eq!(&request_of(&f.messages(merged, 2).await), request);
        assert_eq!(&request_of(&f.messages(issue, 2).await), other);
        let session = f.messages(closed, 2).await;
        assert!(session["waiting"].is_null());
        let card = &session["messages"][1]["approval"];
        assert_eq!(card["state"], "ended");
        let why = card["outcome"].as_str().unwrap();
        assert!(why.ends_with("no plan kept or started."), "{why}");
        assert!(f.shared().tasks.lock().unwrap().is_empty());

        f.script(vec![vec![]]);
        let reply = f.answer(request, true, None).await.unwrap();
        let started = reply["result"]["plan"].as_u64().expect("the plan started");
        assert_eq!(
            reply["outcome"],
            format!(
                "I approved your request to run a plan of 1 step once pull request #12 merges: \
                 ran plan {started}, as pull request acme/app#12 merged already."
            )
        );
        assert!(after::lines(&f.shared()).is_empty());
        f.messages(merged, 4).await;
        f.agent.shutdown().await;
    }

    /// HOLD-1 (#2339): in a session that asks first, the lead's hold of a pull request a plan's
    /// step will merge asks the owner first, and nothing is held until they approve; then the
    /// step's merge is held in the session's name, as Hold merge holds it, in the activity and
    /// the audit. A pull request no plan running here merges, one that merged, and one held
    /// already are refused at once: the owner isn't asked.
    #[tokio::test]
    async fn the_hold_is_asked_for_first_and_made_once_the_owner_approves() {
        let f = fixture(false).await;
        let pauses = merging_twelve(&f);
        let id = f.session().await;
        let lead = lead_of(&f, &id);
        let asking = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &asking, TOOL, json!({ "number": 13 })).await;
        assert!(failed, "{said}");
        assert!(
            said.contains("no plan running here merges pull request acme/app#13"),
            "{said}"
        );
        let merged = ended_pull(&f, 14, ItemState::Merged, 3);
        let (failed, said) = use_tool(&f, &asking, TOOL, json!({ "number": 14 })).await;
        assert!(failed, "{said}");
        let at = crate::runs::utc(merged / 1000);
        assert!(
            said.contains(&format!(
                "pull request acme/app#14 merged at {at} UTC (3 minutes ago): there is no merge \
                 to hold"
            )),
            "{said}"
        );
        assert!(
            asking.pending.lock().unwrap().is_none(),
            "the owner isn't asked"
        );

        let (failed, said) = use_tool(&f, &asking, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with(
                "The owner is asked to approve this: hold the merge of pull request #12 for the \
                 review."
            ),
            "{said}"
        );
        assert!(
            pauses.merge_hold("ship").is_none(),
            "nothing is held before the owner approves"
        );
        assert!(kept(&f).is_empty());
        let review = json!({ "number": 12, "body": "Checked it: no finding." });
        let (reply, _) = approve_then_review(&f, &asking, review).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to hold the merge of pull request #12 for the review: held \
             the merge of pull request acme/app#12 (step ship of plan 5) for the review."
        );
        assert_eq!(reply["result"]["url"], twelve().url);
        assert_eq!(
            pauses.merge_hold("ship").unwrap().by,
            lead,
            "held while the owner reads the review it was taken for"
        );
        let held = kept(&f);
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(
            (
                held[0].session.as_str(),
                held[0].run.as_str(),
                held[0].step.as_str()
            ),
            (id.as_str(), "run-5", "ship")
        );
        assert!(!held[0].reviewed && !held[0].for_round);
        assert_eq!(
            f.feed(),
            [format!(
                "Lead: held the merge of pull request acme/app#12 (step ship of plan 5) for the \
                 review ({lead})"
            )]
        );
        assert_eq!(
            audited_holds(&f),
            [format!(
                "Merge held by {lead} from the lead tools: step ship of run run-5 ({})",
                twelve().url
            )]
        );

        let again = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &again, TOOL, json!({ "number": 12 })).await;
        assert!(failed, "{said}");
        assert!(
            said.contains(&format!(
                "the merge of pull request acme/app#12 (step ship of plan 5) is held already, by \
                 {lead}"
            )),
            "{said}"
        );
        assert!(again.pending.lock().unwrap().is_none());
        f.agent.shutdown().await;
    }

    /// HOLD-1 (#2339): in a session that acts on its own, the lead holds the merge at once,
    /// without asking the owner, in the session's name.
    #[tokio::test]
    async fn the_hold_is_made_without_asking_when_the_session_acts_on_its_own() {
        let f = fixture(false).await;
        let pauses = merging_twelve(&f);
        let id = f.session_in(Mode::OnItsOwn).await;
        let lead = lead_of(&f, &id);
        let tools = tools_of(&f, &id, Mode::OnItsOwn);
        let hold = json!({ "number": 12, "repo": "acme/app" });
        let (failed, said) = use_tool(&f, &tools, TOOL, hold).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains(
                "\"done\": \"held the merge of pull request acme/app#12 (step ship of plan 5) for \
                 the review\""
            ),
            "{said}"
        );
        assert!(
            tools.pending.lock().unwrap().is_none(),
            "the owner isn't asked"
        );
        assert_eq!(pauses.merge_hold("ship").expect("held at once").by, lead);
        assert_eq!(kept(&f).len(), 1);
        assert_eq!(
            f.feed(),
            [format!(
                "Lead: held the merge of pull request acme/app#12 (step ship of plan 5) for the \
                 review ({lead})"
            )]
        );
        f.agent.shutdown().await;
    }

    /// HOLD-1 (#2339): asked to review an open pull request a plan's step will merge, the lead
    /// holds its merge first (the owner approving each change), and the review posted with no
    /// threads releases the hold: the boss may merge it. The audit says who held and released
    /// it, and from where: the lead tools.
    #[tokio::test]
    async fn the_hold_is_released_once_a_review_with_no_threads_is_posted() {
        let f = fixture(false).await;
        let pauses = merging_twelve(&f);
        let id = f.session().await;
        let lead = lead_of(&f, &id);
        let holding = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &holding, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        let review = json!({
            "number": 12,
            "body": "Checked correctness, security, tests and docs: no finding.",
        });
        let (_, request) = approve_then_review(&f, &holding, review).await;
        let Json(session) = get(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(
            session["waiting"]["summary"],
            "post a review comment on pull request #12 with 0 line comments"
        );
        assert!(
            pauses.merge_hold("ship").is_some(),
            "held while the owner reads the review"
        );
        let messages = session["messages"].as_array().unwrap().len();
        f.script(vec![vec![]]);
        let reply = f.answer(&request, true, None).await.unwrap();
        f.messages(&id, messages + 2).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to post a review comment on pull request #12 with 0 line \
             comments: commented on pull request acme/app#12 with 0 line comments, and released \
             its merge hold."
        );
        assert_eq!(reply["result"]["merge_hold"], "released");
        assert_eq!(f.github.reviews.lock().unwrap().len(), 1);
        assert!(pauses.merge_hold("ship").is_none(), "the boss may merge it");
        assert!(kept(&f).is_empty());
        let pull = twelve().url;
        assert_eq!(
            audited_holds(&f),
            [
                format!(
                    "Merge held by {lead} from the lead tools: step ship of run run-5 ({pull})"
                ),
                format!(
                    "Merge hold released by {lead} from the lead tools: step ship of run run-5 \
                     ({pull})"
                ),
            ]
        );
        f.agent.shutdown().await;
    }

    /// HOLD-1 (#2339): a review posted with threads keeps the merge held for the step's review
    /// round, which addresses them: the end of a CI round leaves it held, the end of the review
    /// round releases it, as the audit says. A request for changes without threads, which no
    /// review round addresses, keeps it past the review round, until a later review finds
    /// nothing; once the step has ended its hold is forgotten.
    #[tokio::test]
    async fn the_hold_is_kept_after_a_review_with_threads_until_the_steps_review_round() {
        let f = fixture(false).await;
        let s = f.shared();
        let pauses = merging_twelve(&f);
        let id = f.session_in(Mode::OnItsOwn).await;
        let lead = lead_of(&f, &id);
        let tools = tools_of(&f, &id, Mode::OnItsOwn);
        let hold = json!({ "number": 12 });
        let (failed, said) = use_tool(&f, &tools, TOOL, hold.clone()).await;
        assert!(!failed, "{said}");
        let review = json!({
            "number": 12,
            "body": "One finding.",
            "comments": [{
                "path": "src/lib.rs",
                "line": 40,
                "body": "This drops the error: return it with `?`.",
            }],
        });
        let (failed, said) = use_tool(&f, &tools, "review_pull_request", review).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains(
                "commented on pull request acme/app#12 with 1 line comment, and its merge stays \
                 held until step ship's review round has addressed the review"
            ),
            "{said}"
        );
        assert_eq!(f.github.reviews.lock().unwrap().len(), 1);
        assert!(
            pauses.merge_hold("ship").is_some(),
            "kept for the review round"
        );
        assert!(kept(&f)[0].reviewed && kept(&f)[0].for_round);

        let ci = PullRound::ci(vec!["test".to_owned()], true);
        follow::step_changed(&s, "run-5", 5, "ship", &round_ended(ci));
        assert!(
            pauses.merge_hold("ship").is_some(),
            "a CI round doesn't address the review"
        );
        follow::step_changed(
            &s,
            "run-5",
            5,
            "ship",
            &round_ended(PullRound::review(true)),
        );
        assert!(
            pauses.merge_hold("ship").is_none(),
            "the review round released it"
        );
        assert!(kept(&f).is_empty());
        assert_eq!(
            audited_holds(&f).last().unwrap(),
            &format!(
                "Merge hold released by {lead} (step ship's review round ended): step ship of \
                 run run-5 ({})",
                twelve().url
            )
        );

        let (failed, said) = use_tool(&f, &tools, TOOL, hold.clone()).await;
        assert!(!failed, "{said}");
        let changes = json!({
            "number": 12,
            "event": "request_changes",
            "body": "The error is dropped: return it with `?`.",
        });
        let (failed, said) = use_tool(&f, &tools, "review_pull_request", changes).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains(
                "requested changes on pull request acme/app#12 with 0 line comments, and its \
                 merge stays held until the owner releases it on step ship's card, or a later \
                 review finds nothing"
            ),
            "{said}"
        );
        assert!(kept(&f)[0].reviewed && !kept(&f)[0].for_round);
        follow::step_changed(
            &s,
            "run-5",
            5,
            "ship",
            &round_ended(PullRound::review(true)),
        );
        assert!(
            pauses.merge_hold("ship").is_some(),
            "no review round addresses a request for changes with no thread"
        );
        let settled = json!({ "number": 12, "body": "The error is returned now: no finding." });
        let (failed, said) = use_tool(&f, &tools, "review_pull_request", settled).await;
        assert!(!failed, "{said}");
        assert!(said.contains(", and released its merge hold"), "{said}");
        assert!(
            pauses.merge_hold("ship").is_none(),
            "a later review found nothing"
        );

        let (failed, said) = use_tool(&f, &tools, TOOL, hold).await;
        assert!(!failed, "{said}");
        let cancelled = StepState::Cancelled {
            peer: None,
            by: "the owner".to_owned(),
            why: None,
        };
        follow::step_changed(&s, "run-5", 5, "ship", &cancelled);
        assert!(kept(&f).is_empty(), "a step that ended holds nothing");
        f.agent.shutdown().await;
    }

    /// HOLD-1 (#2339): the hold is released when the owner rejects the review it was taken
    /// for, and when the session is deleted, as the audit says: by the owner, from the web UI.
    /// Only the lead's own hold is: one the owner took after releasing it stays, whatever the
    /// review.
    #[tokio::test]
    async fn the_hold_is_released_when_the_review_is_rejected_or_the_session_deleted() {
        let f = fixture(false).await;
        let pauses = merging_twelve(&f);
        let id = f.session().await;
        let lead = lead_of(&f, &id);
        let holding = tools_of(&f, &id, Mode::OnItsOwn);
        let hold = json!({ "number": 12 });
        let (failed, said) = use_tool(&f, &holding, TOOL, hold.clone()).await;
        assert!(!failed, "{said}");

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let review = json!({
            "number": 12,
            "body": "One finding.",
            "comments": [{ "path": "src/lib.rs", "line": 4, "body": "Name it for what it does." }],
        });
        let (failed, said) = use_tool(&f, &asking, "review_pull_request", review).await;
        assert!(!failed, "{said}");
        let (request, messages) = save_asked(&f, &asking);
        f.script(vec![vec![]]);
        // A rejection still reaches the lead even if the pull just closed.
        ended_pull(&f, 12, ItemState::ClosedUnmerged, 1);
        let reply = f
            .answer(&request, false, Some("Not this one."))
            .await
            .unwrap();
        assert_eq!(
            reply["outcome"],
            "I rejected your request to post a review comment on pull request #12 with 1 line \
             comment. The merge hold you took for it is released.\n\nMy note: Not this one."
        );
        assert!(
            pauses.merge_hold("ship").is_none(),
            "the rejected review released it"
        );
        assert!(kept(&f).is_empty());
        assert!(f.github.reviews.lock().unwrap().is_empty());
        f.messages(&id, messages + 2).await;

        f.github.pulls.lock().unwrap().remove(&12);
        let (failed, said) = use_tool(&f, &holding, TOOL, hold.clone()).await;
        assert!(!failed, "{said}");
        assert!(pauses.release_merge("ship"));
        assert!(pauses.hold_merge("ship", "you"));
        let settled = json!({ "number": 12, "body": "Checked it: no finding." });
        let (failed, said) = use_tool(&f, &holding, "review_pull_request", settled).await;
        assert!(!failed, "{said}");
        assert!(!said.contains("merge_hold"), "{said}");
        assert_eq!(
            pauses.merge_hold("ship").unwrap().by,
            "you",
            "the owner's own hold stays"
        );
        assert!(pauses.release_merge("ship"));

        let (failed, said) = use_tool(&f, &holding, TOOL, hold).await;
        assert!(!failed, "{said}");
        assert!(pauses.merge_hold("ship").is_some());
        let Json(deleted) = delete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(deleted["deleted"], id.as_str());
        assert!(
            pauses.merge_hold("ship").is_none(),
            "deleting the session released it"
        );
        assert!(kept(&f).is_empty());
        let held = format!(
            "Merge held by {lead} from the lead tools: step ship of run run-5 ({})",
            twelve().url
        );
        assert_eq!(
            audited_holds(&f),
            [
                held.clone(),
                format!(
                    "Merge hold released by you (rejecting {lead}'s review) from the web UI: \
                     step ship of run run-5 ({})",
                    twelve().url
                ),
                held.clone(),
                held,
                format!(
                    "Merge hold released by you (deleting {lead}) from the web UI: step ship of \
                     run run-5 ({})",
                    twelve().url
                ),
            ]
        );
        f.agent.shutdown().await;
    }

    /// HOLD-3 (#2339): a hold never outlasts the review it was taken for. A turn of the lead's
    /// that ends with the review neither posted nor asked for releases it, as the audit says:
    /// one that holds the merge on its own and answers without reviewing, in a session that
    /// asks first the turn the owner's approval of the hold starts, and a turn the owner
    /// cancels. So does archiving the session before the review. A hold whose review was posted
    /// stays past its turn's end and the session's archiving, for what the review left to
    /// address.
    #[tokio::test]
    async fn a_hold_is_released_when_its_turn_ends_or_its_session_is_archived_without_the_review() {
        let f = fixture(false).await;
        let s = f.shared();
        let pauses = merging_twelve(&f);
        let url = twelve().url;
        let held = |by: &str| {
            format!("Merge held by {by} from the lead tools: step ship of run run-5 ({url})")
        };
        let released = |by: &str, why: &str| {
            format!("Merge hold released by {by} ({why}): step ship of run run-5 ({url})")
        };
        let archive = |id: &str| {
            set_archived(
                State(f.shared()),
                Path(id.to_owned()),
                Json(ArchiveBody { archived: true }),
            )
        };

        // On its own, a turn holds the merge, then answers without reviewing.
        let own = f.session_in(Mode::OnItsOwn).await;
        f.script(vec![vec![(TOOL, json!({ "number": 12 }))]]);
        let _ = f.ask(&own, "Review pull request #12").await.unwrap();
        let session = f.messages(&own, 2).await;
        assert_eq!(
            session["messages"][1]["tools"][0]["error"], false,
            "{session}"
        );
        let lead = lead_of(&f, &own);
        assert!(
            pauses.merge_hold("ship").is_none(),
            "its turn ended without the review"
        );
        assert!(kept(&f).is_empty());
        let turn_ended = "its turn ended without the review";
        assert_eq!(
            audited_holds(&f),
            [held(&lead), released(&lead, turn_ended)]
        );

        // Asking first, the turn the owner's approval of the hold starts answers without asking
        // for the review.
        let asking = f.session().await;
        let other = lead_of(&f, &asking);
        let tools = tools_of(&f, &asking, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &tools, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        approve_asked(&f, &tools).await;
        assert!(
            pauses.merge_hold("ship").is_none(),
            "the turn the approval started didn't review it"
        );
        assert!(kept(&f).is_empty());
        assert_eq!(
            audited_holds(&f)[2..],
            [held(&other), released(&other, turn_ended)]
        );

        // A turn that posts its review with threads leaves the hold for the step's review round,
        // past the turn's end and the session's archiving.
        let review = json!({
            "number": 12,
            "body": "One finding.",
            "comments": [{ "path": "src/lib.rs", "line": 40, "body": "Return the error." }],
        });
        f.script(vec![vec![
            (TOOL, json!({ "number": 12 })),
            ("review_pull_request", review),
        ]]);
        let _ = f.ask(&own, "Review it again").await.unwrap();
        f.messages(&own, 4).await;
        assert_eq!(f.github.reviews.lock().unwrap().len(), 1);
        assert!(
            pauses.merge_hold("ship").is_some(),
            "kept for the review round"
        );
        let Json(archived) = archive(&own).await.unwrap();
        assert!(archived["archived_ms"].is_u64(), "{archived}");
        assert!(
            pauses.merge_hold("ship").is_some(),
            "kept for the review round, though the session is archived"
        );
        follow::step_changed(
            &s,
            "run-5",
            5,
            "ship",
            &round_ended(PullRound::review(true)),
        );
        assert!(pauses.merge_hold("ship").is_none());

        // A session archived before its review: its hold is released.
        let third = lead_of(&f, &asking);
        let holding = tools_of(&f, &asking, Mode::OnItsOwn);
        let (failed, said) = use_tool(&f, &holding, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        assert!(pauses.merge_hold("ship").is_some());
        let Json(archived) = archive(&asking).await.unwrap();
        assert!(archived["archived_ms"].is_u64(), "{archived}");
        assert!(
            pauses.merge_hold("ship").is_none(),
            "archived before its review"
        );
        assert!(kept(&f).is_empty());
        assert_eq!(
            audited_holds(&f)[4..],
            [
                held(&lead),
                released(&lead, "step ship's review round ended"),
                held(&third),
                released(&third, "its session was archived without the review"),
            ]
        );

        // A turn the owner cancels before the review.
        let stopped = f.session_in(Mode::OnItsOwn).await;
        let fourth = lead_of(&f, &stopped);
        let holding = tools_of(&f, &stopped, Mode::OnItsOwn);
        let (failed, said) = use_tool(&f, &holding, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        f.lead.hang.store(true, Ordering::SeqCst);
        let _ = f.ask(&stopped, "Take your time").await.unwrap();
        let Json(ended) = cancel(State(f.shared()), Path(stopped.clone()))
            .await
            .unwrap();
        assert_eq!(ended["messages"][1]["ended"], "cancelled", "{ended}");
        assert!(
            pauses.merge_hold("ship").is_none(),
            "the cancelled turn didn't review it"
        );
        assert_eq!(
            audited_holds(&f)[8..],
            [held(&fourth), released(&fourth, turn_ended)]
        );
        f.agent.shutdown().await;
    }

    /// HOLD-2 (#2339): a review of a pull request that merged meanwhile isn't posted, even in a
    /// session that acts on its own: the lead is told when it merged ("6 minutes ago"), and the
    /// owner is offered to file the review's findings as an issue instead, which asks them
    /// first. The offer says which pull request it was for and how and when it ended; approved,
    /// the issue is filed with the review's text and each finding with its lines.
    #[tokio::test]
    async fn a_review_of_a_pull_request_that_merged_meanwhile_offers_an_issue_instead() {
        let f = fixture(false).await;
        merging_twelve(&f);
        let id = f.session_in(Mode::OnItsOwn).await;
        let tools = tools_of(&f, &id, Mode::OnItsOwn);
        let finding = "This drops the error: return it with `?`.";
        let review = json!({
            "number": 12,
            "event": "request_changes",
            "body": "Checked correctness, security, tests and docs: one finding.",
            "comments": [{ "path": "src/lib.rs", "line": 40, "start_line": 38, "body": finding }],
        });
        let merged = ended_pull(&f, 12, ItemState::Merged, 6);
        let (failed, said) = use_tool(&f, &tools, "review_pull_request", review).await;
        assert!(!failed, "{said}");
        let at = crate::runs::utc(merged / 1000);
        let summary = format!(
            "file the review's findings as a bug issue \"{TITLE}\" instead, as pull request \
             acme/app#12 merged before the review was posted"
        );
        assert_eq!(
            said,
            format!(
                "The review wasn't posted: pull request acme/app#12 merged at {at} UTC (6 \
                 minutes ago), before the review was posted. The owner is asked to approve this \
                 instead: {summary}. An offer always asks first, even when you act on your own. \
                 Your turn ends now; their answer will be your next message."
            )
        );
        assert!(
            f.github.reviews.lock().unwrap().is_empty(),
            "nothing is posted on a merged pull request"
        );
        let offer = tools.pending.lock().unwrap().clone();
        let offer = offer.expect("the offer asks the owner, even on its own");
        assert_eq!(
            (offer.tool.as_str(), offer.summary.as_str()),
            ("file_issue", summary.as_str())
        );
        assert_eq!(offer.arguments["title"], TITLE);
        assert_eq!(offer.arguments["kind"], "bug");
        assert_eq!(
            offer.arguments["instead_of"],
            json!({
                "repo": "acme/app",
                "number": 12,
                "url": twelve().url,
                "state": "merged",
                "at_ms": merged,
            })
        );
        let body = offer.arguments["body"].as_str().unwrap().to_owned();
        assert!(
            body.starts_with(&format!(
                "Pull request [acme/app#12]({}) merged at {at} UTC, before a lead's review of it \
                 was posted",
                twelve().url
            )),
            "{body}"
        );
        assert!(
            body.contains(
                "## The review\n\nChecked correctness, security, tests and docs: one finding.\n"
            ),
            "{body}"
        );
        assert!(
            body.contains(&format!("### `src/lib.rs`, lines 38 to 40\n\n{finding}\n")),
            "{body}"
        );

        let reply = approve_asked(&f, &tools).await;
        assert_eq!(
            reply["outcome"],
            format!("I approved your request to {summary}: filed #42 \"{TITLE}\".")
        );
        let filed = f.github.filed.lock().unwrap().clone();
        assert_eq!(filed.len(), 1);
        assert_eq!((filed[0].title.as_str(), filed[0].kind), (TITLE, Kind::Bug));
        assert_eq!(filed[0].body, body);
        f.agent.shutdown().await;
    }

    /// HOLD-2 (#2339): a pull request that closed without merging after the owner approved the
    /// review gets the same offer: approving the review posts nothing and says when it closed,
    /// and the session asks the owner to file the findings as an issue instead, with no turn of
    /// the lead's until they answer; the merge hold taken for the review is released. A review
    /// asked for once it had closed gets the offer at once.
    #[tokio::test]
    async fn a_review_of_a_pull_request_that_closed_meanwhile_gets_the_same_offer() {
        let f = fixture(false).await;
        let pauses = merging_twelve(&f);
        let id = f.session().await;
        let lead = lead_of(&f, &id);
        let holding = tools_of(&f, &id, Mode::OnItsOwn);
        let (failed, said) = use_tool(&f, &holding, TOOL, json!({ "number": 12 })).await;
        assert!(!failed, "{said}");
        let asking = tools_of(&f, &id, Mode::AskFirst);
        let review = json!({
            "number": 12,
            "body": "Checked the docs: one finding.",
            "comments": [{ "path": "README.md", "line": 3, "body": "Say what the flag does." }],
        });
        let (failed, said) = use_tool(&f, &asking, "review_pull_request", review.clone()).await;
        assert!(!failed, "{said}");
        let (request, messages) = save_asked(&f, &asking);
        let closed = ended_pull(&f, 12, ItemState::ClosedUnmerged, 2);
        *f.github.open_once.lock().unwrap() = Some(12);
        let reply = f.answer(&request, true, None).await.unwrap();
        let at = crate::runs::utc(closed / 1000);
        assert_eq!(
            reply["outcome"],
            format!(
                "I approved your request to post a review comment on pull request #12 with 1 \
                 line comment, but it wasn't posted: pull request acme/app#12 closed without \
                 merging at {at} UTC (2 minutes ago), before the review was posted. Its findings \
                 are offered as an issue instead."
            )
        );
        assert_eq!(reply["offered"], true);
        assert!(f.github.reviews.lock().unwrap().is_empty());
        assert!(
            pauses.merge_hold("ship").is_none(),
            "nothing is left to merge"
        );
        assert!(kept(&f).is_empty());
        assert_eq!(
            audited_holds(&f).last().unwrap(),
            &format!(
                "Merge hold released by {lead} (its pull request closed before the review) from \
                 the lead tools: step ship of run run-5 ({})",
                twelve().url
            )
        );

        let session = f.messages(&id, messages + 2).await;
        assert_eq!(
            session["messages"].as_array().unwrap().len(),
            messages + 2,
            "no turn of the lead's"
        );
        let summary = format!(
            "file the review's findings as a task issue \"{TITLE}\" instead, as pull request \
             acme/app#12 closed without merging before the review was posted"
        );
        let offering = &session["messages"][messages + 1];
        assert_eq!(
            offering["text"],
            format!("I'd like to {summary}. Approve it, or reject it with a note.")
        );
        let offer = &offering["approval"];
        assert_eq!(offer["tool"], "file_issue");
        assert_eq!(offer["state"], "waiting");
        assert_eq!(offer["arguments"]["kind"], "task");
        assert_eq!(offer["arguments"]["instead_of"]["state"], "closed");
        assert_eq!(offer["arguments"]["instead_of"]["at_ms"], closed);
        assert_eq!(session["waiting"]["id"], offer["id"]);
        f.script(vec![vec![]]);
        let offered = offer["id"].as_str().unwrap();
        let reply = f.answer(offered, true, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            format!("I approved your request to {summary}: filed #42 \"{TITLE}\".")
        );
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        f.messages(&id, messages + 4).await;

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &asking, "review_pull_request", review).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with(&format!(
                "The review wasn't posted: pull request acme/app#12 closed without merging at \
                 {at} UTC"
            )),
            "{said}"
        );
        let asked = asking.pending.lock().unwrap().clone().expect("the offer");
        assert_eq!(asked.tool, "file_issue");
        f.agent.shutdown().await;
    }
}
