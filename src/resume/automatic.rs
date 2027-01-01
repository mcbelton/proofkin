//! The boss's pending automatic resumes. A ticket outlives the agent, but the normal
//! resume checkpoint owns the run once it has started.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::time::{Instant, sleep_until};

use super::{
    AUTO_DELAYS, Automatic, ReadyResume, prepare_profile, ready_with, running_plan, still_going,
};
use crate::Agent;
use crate::plan::{
    self, Plan, Recipients, Step, StepState, Target, admits_step, choose_peer, model_wait,
    pause_wait,
};
use crate::profile::Profile;
use crate::runs::{RunLinks, RunRecord, unix_now};

const PEER_WAIT: Duration = Duration::from_secs(60 * 60);

fn ticket(profile: &Profile, id: &str) -> PathBuf {
    profile.runs_dir().join(id).join("auto-resume.pending")
}

pub(crate) fn pending(profile: &Profile, id: &str) -> bool {
    ticket(profile, id).is_file()
}

/// A manual resume supersedes a pending automatic one as soon as its checkpoint is saved.
pub(crate) fn clear(profile: &Profile, id: &str) -> Result<()> {
    match std::fs::remove_file(ticket(profile, id)) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// Whether `profile`'s boss resumes `run` by itself, with why the run stopped.
fn decide(profile: &Profile, run: &RunRecord) -> Result<Option<(Automatic, String)>> {
    let ended = run.steps.iter().map(|record| (&record.step, &record.state));
    follows(
        profile,
        &run.plan_text,
        &run.id,
        ended,
        run.automatic_resume.as_ref(),
    )
}

/// [`decide`] with automatic resumes on: whether `run`'s plan leaves it to the boss.
fn decide_by_plan(run: &RunRecord) -> Result<Option<(Automatic, String)>> {
    let ended = run.steps.iter().map(|record| (&record.step, &record.state));
    by_plan(
        &run.plan_text,
        &run.id,
        ended,
        run.automatic_resume.as_ref(),
    )
}

/// Whether `profile`'s boss resumes run `id` of plan `text` by itself once it stops, its steps
/// having ended as `ended` says, after the automatic resume `earlier` (the one that made it, if
/// one did): none when its owner turned automatic resumes off or its plan says `resume: off`,
/// else as [`Automatic::of_steps`] says (an error once the automatic resumes are used up).
/// What [`decide`] asks of a run that stopped, and what a failed step's `retry` says while its
/// run still goes on (#2961, see [`super::retries`]).
pub(crate) fn follows<'a>(
    profile: &Profile,
    text: &str,
    id: &str,
    ended: impl IntoIterator<Item = (&'a Step, &'a StepState)>,
    earlier: Option<&Automatic>,
) -> Result<Option<(Automatic, String)>> {
    if profile.config.auto_resume_off {
        return Ok(None);
    }
    by_plan(text, id, ended, earlier)
}

/// [`follows`] with automatic resumes on.
fn by_plan<'a>(
    text: &str,
    id: &str,
    ended: impl IntoIterator<Item = (&'a Step, &'a StepState)>,
    earlier: Option<&Automatic>,
) -> Result<Option<(Automatic, String)>> {
    if Plan::parse(text)?.resume_off {
        return Ok(None);
    }
    Automatic::of_steps(id, ended, earlier).map_err(anyhow::Error::msg)
}

/// An automatic resume the boss still means to make (see `GET /api/state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingResume {
    /// The run that stopped.
    pub run: String,
    /// When the resume is due; it may then wait up to an hour for the peers its steps need. One
    /// that holds a pull request step's branch, the resumed run itself waits for (#4013).
    pub due_unix: u64,
    /// Which automatic try it is, of how many.
    pub try_number: usize,
    pub tries: usize,
    /// Why the run stopped: its first step that a machine stopped, and where.
    pub reason: String,
}

/// The automatic resumes `profile`'s boss still means to make, soonest first: each run with a
/// pending ticket that the owner and its plan leave to the boss, unless one of `links`
/// (saved or still going) resumes it already.
pub fn waiting(profile: &Profile, links: &[RunLinks]) -> Vec<PendingResume> {
    if profile.config.auto_resume_off {
        return Vec::new();
    }
    waiting_if_on(profile, links)
}

/// [`waiting`] as it is with automatic resumes on, whatever the owner's setting says: a list
/// kept across changes of the setting, which its keeper checks each time it answers.
pub fn waiting_if_on(profile: &Profile, links: &[RunLinks]) -> Vec<PendingResume> {
    let dir = profile.runs_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let waiting = entries.flatten().filter_map(|entry| {
        let id = entry.file_name().to_string_lossy().into_owned();
        if !pending(profile, &id) || links.iter().any(|l| l.resumes.as_ref() == Some(&id)) {
            return None;
        }
        let run = RunRecord::load(&dir, &id).ok().filter(|run| run.id == id)?;
        pending_of(&run)
    });
    soonest_first(waiting.collect())
}

/// The automatic resume the boss makes of saved run `run` while it has a pending ticket, with
/// automatic resumes on (see [`waiting_if_on`]): what the runs index keeps of it (#3364).
pub fn pending_of(run: &RunRecord) -> Option<PendingResume> {
    let (automatic, reason) = decide_by_plan(run).ok().flatten()?;
    Some(PendingResume {
        due_unix: run
            .finished_unix
            .saturating_add(automatic.delay().as_secs()),
        try_number: automatic.try_number,
        tries: AUTO_DELAYS.len(),
        reason,
        run: run.id.clone(),
    })
}

/// [`waiting_if_on`] among `resumes`, those the saved runs would have (see [`pending_of`]):
/// no run record is read (#3364).
pub fn waiting_among<'a>(
    profile: &Profile,
    resumes: impl IntoIterator<Item = &'a PendingResume>,
    links: &[RunLinks],
) -> Vec<PendingResume> {
    let waiting = resumes.into_iter().filter(|resume| {
        pending(profile, &resume.run)
            && !links
                .iter()
                .any(|l| l.resumes.as_deref() == Some(resume.run.as_str()))
    });
    soonest_first(waiting.cloned().collect())
}

fn soonest_first(mut waiting: Vec<PendingResume>) -> Vec<PendingResume> {
    waiting.sort_by(|a, b| (a.due_unix, &a.run).cmp(&(b.due_unix, &b.run)));
    waiting
}

type Launch = dyn Fn(Retrier, ReadyResume) -> Result<()> + Send + Sync;
type Warn = dyn Fn(String) + Send + Sync;
type Changed = dyn Fn() + Send + Sync;

#[derive(Clone)]
pub struct Retrier {
    agent: Agent,
    profile: Profile,
    launch: Arc<Launch>,
    warn: Arc<Warn>,
    tickets_changed: Arc<Changed>,
    /// The runs still going whose owner was told that they need them, each by its step that
    /// said so (see [`Self::step_changed`]).
    told: Arc<Mutex<HashMap<String, String>>>,
}

impl Retrier {
    pub fn new(
        agent: Agent,
        profile: Profile,
        launch: impl Fn(Self, ReadyResume) -> Result<()> + Send + Sync + 'static,
        warn: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        Self {
            agent,
            profile,
            launch: Arc::new(launch),
            warn: Arc::new(warn),
            tickets_changed: Arc::new(|| {}),
            told: Arc::default(),
        }
    }

    /// Calls `changed` once a ticket is made, or cleared because the run was resumed, taken
    /// over or given up: what keeps the pending resumes (see [`waiting`]) reads them again.
    pub fn on_tickets_changed(mut self, changed: impl Fn() + Send + Sync + 'static) -> Self {
        self.tickets_changed = Arc::new(changed);
        self
    }

    /// Picks up tickets not yet consumed when the boss last stopped.
    pub fn restore(&self) {
        let entries = match std::fs::read_dir(self.profile.runs_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => {
                (self.warn)(format!("Could not read pending automatic resumes: {err}"));
                return;
            }
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if !pending(&self.profile, &id) {
                continue;
            }
            match RunRecord::load(&self.profile.runs_dir(), &id) {
                Ok(run) if run.id == id => self.queue(
                    &run,
                    Duration::from_secs(unix_now().saturating_sub(run.finished_unix)),
                    true,
                ),
                Ok(_) => {
                    self.failed(&id, "the evidence record has a different run id");
                    self.clear(&id);
                }
                Err(err) => {
                    self.failed(&id, err);
                    self.clear(&id);
                }
            }
        }
    }

    /// Called only for a plan and after its evidence record has been saved.
    pub fn saved(&self, run: &RunRecord) {
        self.queue(run, Duration::ZERO, false);
    }

    /// Step `step` of run `id` of plan `text`, which the automatic resume `automatic` made, is
    /// now `state`, the run still going. Once it gave up on the member holding its branch, the
    /// run is its owner's, told so at once: other steps may run for hours yet (#4013).
    /// [`Self::saved`] doesn't tell them again, unless the step was tried again meanwhile.
    pub(crate) fn step_changed(
        &self,
        text: &str,
        id: &str,
        step: &Step,
        state: &StepState,
        automatic: &Automatic,
    ) {
        if !state.finished() {
            let mut told = self.told.lock().unwrap();
            if told.get(id) == Some(&step.id) {
                told.remove(id);
            }
            return;
        }
        if Automatic::stayed_away(step, state).is_none()
            || self.told.lock().unwrap().contains_key(id)
        {
            return;
        }
        let Ok(profile) = self.profile.reload() else {
            return; // Told once the run is saved.
        };
        if let Err(why) = follows(&profile, text, id, [(step, state)], Some(automatic)) {
            let mut told = self.told.lock().unwrap();
            told.insert(id.to_owned(), step.id.clone());
            drop(told);
            (self.warn)(why.to_string());
        }
    }

    fn queue(&self, run: &RunRecord, elapsed: Duration, restoring: bool) {
        let told = self.told.lock().unwrap().remove(&run.id).is_some();
        let decision = self
            .profile
            .reload()
            .and_then(|profile| decide(&profile, run));
        let automatic = match decision {
            Ok(Some((automatic, _))) => automatic,
            Ok(None) => {
                if restoring {
                    self.clear(&run.id);
                }
                return;
            }
            Err(err) => {
                if !told {
                    (self.warn)(err.to_string());
                }
                if restoring {
                    self.clear(&run.id);
                }
                return;
            }
        };
        let id = run.id.clone();
        if !restoring {
            if let Err(err) = std::fs::write(ticket(&self.profile, &id), b"") {
                self.failed(&id, err);
                return;
            }
            (self.tickets_changed)();
        }
        let boss = self.clone();
        let now = Instant::now();
        let due = now + automatic.delay().saturating_sub(elapsed);
        let deadline = now + PEER_WAIT.saturating_sub(elapsed);
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = boss.agent.wait_stopped() => {} // Leave the ticket for the next start.
                result = boss.retry(&id, automatic, due, deadline) => {
                    if let Err(err) = result {
                        boss.failed(&id, err);
                    }
                    boss.clear(&id);
                }
            }
        });
    }

    async fn retry(
        &self,
        id: &str,
        mut automatic: Automatic,
        due: Instant,
        deadline: Instant,
    ) -> Result<()> {
        sleep_until(due).await;
        // Standby can last indefinitely. Start looking for peers once this agent can work.
        let mut deadline = deadline;
        if self.agent.standby() {
            self.agent.wait_online().await;
            deadline = Instant::now() + PEER_WAIT;
        }
        let profile = self.profile.reload()?;
        let dir = profile.runs_dir();
        if !pending(&profile, id)
            || profile.config.auto_resume_off
            || still_going(&profile.runs_in_progress_dir(), id).is_some()
            || RunRecord::list(&dir)?
                .iter()
                .any(|r| r.resumes.as_deref() == Some(id))
        {
            return Ok(());
        }
        // A step its timeout cancelled runs again with twice the time (#2961).
        let ask = Automatic::ask(&RunRecord::load(&dir, id)?);
        let mut resumed = prepare_profile(&profile, id, &self.agent.id().to_string(), &ask)?;
        // A fan-in its timeout cancelled runs again on the plan's code model, where one of the
        // peers connected once the resume starts offers it (#3830).
        let escalations = resumed.escalations(&profile)?;
        let mut running = resumed.running_plan();
        let mut escalated_plan = None;
        loop {
            if !pending(&profile, id) || self.profile.reload()?.config.auto_resume_off {
                return Ok(());
            }
            if self.agent.standby() {
                self.agent.wait_online().await;
                deadline = Instant::now() + PEER_WAIT;
                continue;
            }
            let peers = self.agent.peers();
            let squads = self.agent.squads(&profile);
            if let Some(escalations) = &escalations {
                let mut plan = resumed.plan.clone();
                let recipients = Recipients::of(&self.agent, &profile);
                let (kb, skills) = (profile.knowledge(), profile.skills());
                let check = |plan: &Plan| {
                    plan::preflight_untimed(plan, &peers, &squads, &kb, &skills, &recipients)
                };
                automatic.escalated =
                    escalations.apply(&mut plan, &peers, &squads, &recipients, check);
                running = running_plan(&plan, &resumed.reused);
                escalated_plan = Some(plan);
            }
            let waited = Instant::now() >= deadline;
            let unavailable = running.steps.iter().find_map(|step| {
                if let Some(pull) = resumed.pulls.get(&step.id) {
                    return (!waited && !pull.original_online(step, &peers)).then(|| {
                        format!(
                            "waiting for {} to follow the pull request",
                            pull.request.from
                        )
                    });
                }
                // Only that member can open its pull request: while it is away, the resumed run
                // waits for it, its card saying so, until it stays away too long (#4013).
                let holder = plan::holds_branch(&resumed.plan, step, &resumed.finished, &squads);
                if let Some(holder) = &holder
                    && !peers.iter().any(|peer| &peer.name == holder)
                {
                    return None;
                }
                match &step.target {
                    Target::Peer(name) if name != "me" => {
                        match peers.iter().find(|peer| &peer.name == name) {
                            Some(peer) => peer
                                .pause()
                                .filter(|pause| pause.standby || !step.approve)
                                .map(|pause| pause.waiting())
                                // Its provider refused the step's model a short while ago
                                // (#1963): the resume waits for it to run it again.
                                .or_else(|| model_wait(step, peer)),
                            None => Some(format!("{name} did not connect again within an hour")),
                        }
                    }
                    Target::Squad(_) => {
                        // The member that stopped can't unblock this retry by itself, unless it
                        // holds the step's branch: the step goes back to it.
                        let candidates;
                        let avoid = automatic.avoid.get(&step.id);
                        let avoid = avoid.filter(|stopped| holder.as_ref() != Some(*stopped));
                        let peers = if let Some(stopped) = avoid {
                            candidates = peers
                                .iter()
                                .filter(|peer| &peer.name != stopped && admits_step(peer, step))
                                .cloned()
                                .collect::<Vec<_>>();
                            &candidates
                        } else {
                            &peers
                        };
                        let judged =
                            plan::with_round_provider(&resumed.plan, None, step, &resumed.finished);
                        choose_peer(
                            &judged,
                            peers,
                            &squads,
                            &Default::default(),
                            None,
                            &Default::default(),
                        )
                        .err()
                        .and_then(|error| pause_wait(&error))
                    }
                    _ => None,
                }
            });
            // Past the hour, as when this boss was down, the resumed run still waits for a member
            // holding its branch for as long as that may stay away, then is its owner's (#4013).
            let held = || {
                running.steps.iter().any(|step| {
                    !resumed.pulls.contains_key(&step.id)
                        && plan::holds_branch(&resumed.plan, step, &resumed.finished, &squads)
                            .is_some()
                })
            };
            if waited && (unavailable.is_some() || (resumed.pulls.is_empty() && !held())) {
                bail!(
                    "{}",
                    unavailable.unwrap_or_else(|| "the time to resume passed".into())
                );
            }
            if unavailable.is_none() {
                break;
            }
            sleep_until((Instant::now() + Duration::from_secs(1)).min(deadline)).await;
        }
        if let Some(plan) = escalated_plan {
            resumed.run_instead(plan)?;
        }
        let profile = self.profile.reload()?;
        let squads = self.agent.squads(&profile);
        let mut ready = ready_with(&self.agent, &profile, squads, resumed, Some(automatic))?;
        ready.retrier = Some(self.clone());
        (self.launch)(self.clone(), ready).context("starting the resumed run")
    }

    fn clear(&self, id: &str) {
        match clear(&self.profile, id) {
            Ok(()) => (self.tickets_changed)(),
            Err(err) => (self.warn)(format!(
                "Could not clear the pending automatic resume of run {id}: {err}"
            )),
        }
    }

    fn failed(&self, id: &str, err: impl std::fmt::Display) {
        (self.warn)(format!(
            "run {id} needs the owner: could not resume automatically: {err}"
        ));
    }
}
