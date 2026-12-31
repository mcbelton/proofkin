//! A pull request step's review or CI-fix round that goes on where its step moves (#1600):
//! the peer it moved from hands on what the round changed and hadn't committed, with the
//! round it was and its model's answer once its model had finished, and the peer it moves to
//! applies that in its round on the same head and runs the round's checks on it, rather than
//! starting the round over. A round whose try the machine stopped as its model timed out
//! hands its work on the same way, to the round's next try here (#1677). So does one whose
//! model provider's sign-in failed here (#4476), until its requester moves the step. So does
//! one stopped at a time limit (#4664).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use iroh::EndpointId;

use super::{Inner, PullAsks};
use crate::awake::counted;
use crate::llm::Provider;
use crate::llm::policy::Workspace;
use crate::protocol::{Phase, RoundSignIn};
use crate::pulls::maintenance::{CommentUpdates, UnreadStop};
use crate::pulls::{MovedRound, Opened, RoundRequest};
use crate::worktree::{Applied, Handover, MAX_PATCH_BYTES, Worktree};

/// A review or CI-fix round a pull request step runs (#1600): which round it is, where its
/// worktree hands on what it changed and hadn't committed when its requester stops the step to
/// move it, and its model's answer once its model finished.
pub(super) struct RoundHere {
    head: String,
    check: Option<String>,
    threads: Vec<String>,
    /// How often its model went on after its comments changed (#4181).
    continued: usize,
    left: Arc<Handover>,
    answer: Option<Answer>,
    /// Why its try stopped, when it hands on its work for the round's next try here (#1677,
    /// see [`PullAsks::keep_round`]).
    stopped: Option<String>,
}

/// Applies the work another peer handed on of a moved round (#1600) as `patch` in `wt`, where it
/// may hold only the `.proofkin/` files `may_change` names, as [`Worktree::apply_for_step`] does:
/// it may leave conflicts for the round's model. Else why it doesn't, in one redacted line.
async fn apply_handed(
    wt: &Worktree,
    patch: &str,
    may_change: &[String],
) -> Result<Applied, String> {
    let applied = wt.apply_for_step(patch, may_change).await;
    applied.map_err(|error| why_not_applied(&error))
}

/// Applies the work of a step whose time ran out (#4837) as [`apply_handed`] does, but leaves
/// nothing in `wt` unless all of it applies. It fails when `wt` can't be put back as it was
/// (see [`Worktree::apply_whole`]).
pub(super) async fn apply_handed_whole(
    wt: &mut Worktree,
    patch: &str,
    may_change: &[String],
) -> anyhow::Result<Result<(), String>> {
    let applied = wt.apply_whole(patch, may_change).await?;
    Ok(applied.map_err(|error| why_not_applied(&error)))
}

fn why_not_applied(error: &anyhow::Error) -> String {
    crate::runs::one_line(&crate::redact::redact(&format!("{error:#}")).0)
}

/// What a round's model answered, the model and its provider (none: the round's own).
#[derive(Clone)]
pub(super) struct Answer {
    pub(super) output: String,
    pub(super) model: Option<String>,
    pub(super) provider: Option<Provider>,
}

/// What the peer a pull request step moved from handed on for a round of this one, applied in
/// the round's worktree (#1600): who handed it on, its model's answer when it had finished and
/// answers this round, and else the files it changed, for the model that goes on from them.
/// Or what this peer's last try of the round kept when the machine stopped it (#1677).
pub(super) struct Handed {
    pub(super) from: String,
    /// Why this peer's last try of the round stopped, when the work is that try's: none for
    /// the work of the peer the step moved from.
    pub(super) stopped: Option<String>,
    pub(super) answer: Option<Answer>,
    pub(super) changes: Option<String>,
}

impl PullAsks {
    /// Starts this step's review or CI-fix round on `head`: the CI fix of `check`, or a review
    /// round of the threads whose latest comments are `threads`, whose model went on
    /// `continued` times after they changed. Where its worktree hands on what it changed, if
    /// its requester stops the step to move it before it ends.
    fn begin_round(
        &self,
        head: &str,
        check: Option<&str>,
        threads: Vec<String>,
        continued: usize,
    ) -> Arc<Handover> {
        let left = Arc::new(Handover::default());
        self.limited.store(false, Ordering::SeqCst);
        *self.round.lock().unwrap() = Some(RoundHere {
            head: head.to_owned(),
            check: check.map(str::to_owned),
            threads,
            continued,
            left: Arc::clone(&left),
            answer: None,
            stopped: None,
        });
        left
    }

    /// The machine stopped the round's try (`why`: its model timed out) before it finished
    /// (#1677): it hands on what it changed and hadn't committed as its worktree goes, as a
    /// moved round does, for the round's next try here ([`Inner::carry_round`]). A move
    /// meanwhile hands it on to the peer the step moves to instead.
    pub(super) fn keep_round(&self, why: &str) {
        if let Some(round) = self.round.lock().unwrap().as_mut() {
            round.stopped = Some(why.to_owned());
            round.left.ask();
        }
    }

    /// A time limit stops the round's try (`why`, #4664): from now on what it changed is kept
    /// ([`Self::keep_round`]), also here if its step ends before the try does.
    pub(super) fn limit_round(&self, why: &str) {
        self.keep_round(why);
        self.limited.store(true, Ordering::SeqCst);
    }

    /// The try that [`Self::limit_round`] stopped had changed nothing: the next one starts over.
    pub(super) fn nothing_to_keep(&self) {
        if let Some(round) = self.round.lock().unwrap().as_mut() {
            round.stopped = None;
        }
        self.limited.store(false, Ordering::SeqCst);
    }

    /// Whether the round's stopped try handed its edits on to the next ([`Self::keep_round`]).
    pub(super) fn keeps_round(&self) -> bool {
        let round = self.round.lock().unwrap();
        round.as_ref().is_some_and(|round| round.stopped.is_some())
    }

    /// What the round's last try here kept for its next try ([`Self::keep_round`]), once its
    /// worktree went: why it stopped, and the round, as a move hands one on. Taken once.
    fn take_kept(&self) -> Option<(String, MovedRound)> {
        let why = self.round.lock().unwrap().as_mut()?.stopped.take()?;
        Some((why, self.left_round(Handover::take_here)?))
    }

    /// Forgets what the round's last try here kept: its next try starts without it.
    pub(super) fn drop_kept(&self) {
        self.take_kept();
    }

    /// The worktree that holds what the last try here of the round on `head` (the CI fix of
    /// `check`, or a review round) kept, while that can't be read (#4476).
    fn unread_round(&self, head: &str, check: Option<&str>) -> Option<PathBuf> {
        let round = self.round.lock().unwrap();
        let round = round.as_ref()?;
        let same = round.stopped.is_some() && round.head == head && round.check.as_deref() == check;
        same.then(|| round.left.unread()).flatten()
    }

    /// A failed sign-in stopped the round's merge of its base before its push (`why`), after
    /// its work was checked and committed on `head` (#4476): that work is handed on where the
    /// worktree hands on to, for the peer the step moves to. None when no round of `check` (or
    /// review round) is known here.
    pub(super) fn keep_checked_round(
        &self,
        head: &str,
        check: Option<&str>,
        why: &str,
    ) -> Option<Arc<Handover>> {
        let mut round = self.round.lock().unwrap();
        let round = round
            .as_mut()
            .filter(|round| round.check.as_deref() == check)?;
        round.head = head.to_owned();
        round.stopped = Some(why.to_owned());
        round.left.ask();
        Some(Arc::clone(&round.left))
    }

    /// The round's model answered and its checks run on that (`Some`), or its model works on
    /// an attempt (`None`).
    pub(super) fn round_answered(&self, answer: Option<Answer>) {
        if let Some(round) = self.round.lock().unwrap().as_mut() {
            round.answer = answer;
        }
    }

    /// Its requester stops the step to move it (#1600): a round in progress hands on what it
    /// changed and hadn't committed as its worktree goes.
    pub(super) fn hand_on_round(&self) {
        if let Some(round) = self.round.lock().unwrap().as_ref() {
            round.left.ask();
        }
    }

    /// The round it handed on, once its worktree went: none when no round was in progress,
    /// or it changed nothing. A request of its owner's whose round waits goes with what an
    /// earlier try of it on the same head changed, if one kept that (#4476). A round handed on
    /// here that never started goes on as it came ([`Self::untaken`]).
    pub(super) fn moved_round(&self) -> Option<MovedRound> {
        let untaken = self
            .untaken()
            .filter(|round| round.patch.len() <= MAX_PATCH_BYTES);
        let Some(pending) = self.pending_round.lock().unwrap().take() else {
            return self.left_round(Handover::take).or(untaken);
        };
        let head = self.head.lock().unwrap().clone();
        let head = match head {
            Some(head) => head.to_string(),
            None => untaken.as_ref()?.head.clone(),
        };
        let kept = self
            .keeps_round()
            .then(|| self.left_round(Handover::take))
            .flatten()
            .filter(|round| round.head == head)
            .or(untaken);
        Some(MovedRound {
            pending: Some(pending),
            head,
            ..kept.unwrap_or_default()
        })
    }

    /// The work handed on here for a round that hasn't started, such as one still waiting for
    /// a slot, while the pull request's head is the one it is on.
    fn untaken(&self) -> Option<MovedRound> {
        let head = self.head.lock().unwrap().clone();
        let handed = self.handed.lock().unwrap();
        let (_, round) = handed.as_ref()?;
        let fits = !round.patch.is_empty() && head.is_none_or(|head| *head == *round.head);
        fits.then(|| round.clone())
    }

    /// The round in progress, or its stopped try, with what its worktree left as `take` gives
    /// it.
    fn left_round(&self, take: impl Fn(&Handover) -> Option<String>) -> Option<MovedRound> {
        let round = self.round.lock().unwrap();
        let round = round.as_ref()?;
        let patch = take(&round.left)?;
        let answer = round.answer.clone();
        Some(MovedRound {
            pending: None,
            unmatched: false,
            head: round.head.clone(),
            check: round.check.clone(),
            threads: round.threads.clone(),
            patch,
            answer: answer.as_ref().map(|answer| answer.output.clone()),
            model: answer.as_ref().and_then(|answer| answer.model.clone()),
            provider: answer.and_then(|answer| answer.provider),
            continued: round.continued,
        })
    }

    /// The step's round waits (#4476), its last try stopped by the failed sign-in `sign_in`, if
    /// one stopped it, with what the round's worktree left of it, now that it went. Every
    /// progress says so until the round's model runs again. Returns what its card says of work
    /// that isn't kept as `sign_in` says.
    pub(super) fn waits_for_sign_in(&self, sign_in: Option<&RoundSignIn>) -> Option<String> {
        let Some(sign_in) = sign_in else {
            self.sign_in_over();
            return None;
        };
        let mut sign_in = sign_in.clone();
        let mut note = None;
        let left = {
            let round = self.round.lock().unwrap();
            round.as_ref().map(|round| Arc::clone(&round.left))
        };
        if left.as_ref().is_some_and(|left| left.unread().is_some()) {
            sign_in.unread = true;
            note = Some(
                "those changes couldn't be read as its worktree went, so that stays here with \
                 them, and the next try reads them again"
                    .to_owned(),
            );
        } else {
            // Its files may not have been counted as it stopped, though they were kept.
            if sign_in.files.is_none() {
                sign_in.files = left.as_ref().and_then(|left| left.files());
            }
            match left.and_then(|left| left.size()) {
                Some(size) if size > MAX_PATCH_BYTES => {
                    sign_in.too_large = true;
                    note = Some(format!(
                        "that is too large to hand on ({} MB of at most {} MB), so it stays here",
                        size.div_ceil(1_000_000),
                        MAX_PATCH_BYTES / 1_000_000
                    ));
                }
                Some(_) => {}
                None if sign_in.files.is_none() => {}
                None => {
                    sign_in.files = None;
                    note = Some(
                        "those changes couldn't be kept as its worktree went: the next try starts \
                         over"
                            .to_owned(),
                    );
                }
            }
        }
        *self.sign_in.lock().unwrap() = Some(sign_in);
        note
    }

    /// No round of the step waits for a sign-in that failed. Whether one did.
    pub(super) fn sign_in_over(&self) -> bool {
        let mut sign_in = self.sign_in.lock().unwrap();
        sign_in.take_if(|sign_in| sign_in.failed).is_some()
    }

    /// A round's model answered here, so its provider's sign-in works (#4476): the next
    /// progress reports tell the step's requester, which may have seen it fail.
    pub(super) fn signed_in_again(&self, provider: Provider) {
        *self.sign_in.lock().unwrap() = Some(RoundSignIn {
            provider,
            failed: false,
            at: crate::runs::unix_now(),
            files: None,
            too_large: false,
            unread: false,
        });
    }

    /// Its requester says the sign-in that failed here at `at` works again (#4476): the step's
    /// next look, now, goes on with the rounds that wait for it. Nothing for any other failure,
    /// nor when it says so again, as it does while a round still can't read its changes.
    pub(super) fn sign_in_works(&self, at: u64) {
        if self.waits_since(at).is_none() {
            return;
        }
        let mut signed_in = self.signed_in.lock().unwrap();
        if signed_in.is_none_or(|(known, _)| known != at) {
            *signed_in = Some((at, false));
            self.wake.notify_one();
        }
    }

    /// The failed sign-in its requester said works again since the step's last look, unless
    /// one failed after that.
    pub(super) fn take_signed_in(&self) -> Option<RoundSignIn> {
        let at = {
            let mut signed_in = self.signed_in.lock().unwrap();
            let (at, taken) = signed_in.as_mut().filter(|(_, taken)| !*taken)?;
            *taken = true;
            *at
        };
        self.waits_since(at)
    }

    /// The sign-in a round of the step waits for, if that failed at `at`.
    fn waits_since(&self, at: u64) -> Option<RoundSignIn> {
        let sign_in = self.sign_in.lock().unwrap();
        let failed = sign_in.as_ref()?;
        (failed.failed && failed.at == at).then(|| failed.clone())
    }

    /// The owner's request `request`, whose round's try a failed sign-in stopped, still waits
    /// for its round (#4476): it goes with the step if that moves, as one waiting for its
    /// first slot does.
    pub(super) fn request_waits(&self, request: RoundRequest) {
        *self.pending_round.lock().unwrap() = Some(request);
    }

    /// No request of the kinds `over` says waits for its round.
    pub(super) fn request_over(&self, over: impl Fn(RoundRequest) -> bool) {
        let mut pending = self.pending_round.lock().unwrap();
        pending.take_if(|request| over(*request));
    }

    /// The round the peer the step moved from handed on, for this step's round on `head` of
    /// the same kind (the CI fix of `check`, or a review round), with that peer's name. It is
    /// taken once; a round of another kind or on another head leaves it.
    fn take_handed(&self, head: &str, check: Option<&str>) -> Option<(String, MovedRound)> {
        let mut handed = self.handed.lock().unwrap();
        let fits = handed
            .as_ref()
            .is_some_and(|(_, round)| round.head == head && round.check.as_deref() == check);
        if fits { handed.take() } else { None }
    }
}

/// Rounds a failed sign-in (#4476) or a time limit (#4664) stopped here, whose step then left,
/// by the step's requester and its pull request's address: what each had changed and hadn't
/// committed, and since when it is kept.
pub(super) type RoundsLeft = HashMap<(EndpointId, String), (Instant, MovedRound)>;

/// What a pull request step's requester said last is left of its `timeout=`
/// ([`crate::protocol::Message::PullTimeLeft`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct StepTime {
    left: Duration,
    /// What more there is while a round merges the base branch in.
    merging: Duration,
    at: tokio::time::Instant,
}

/// The most of its step's time a round stopped before its end leaves, to keep its edits and
/// report them: at most half of what is left.
const TIME_TO_KEEP: Duration = Duration::from_secs(120);

/// For how long what the requester said last goes on running down: it says it again well
/// before, so past that it is away, and counts no time either.
const TIME_HEARD: Duration = Duration::from_secs(30);

impl Inner {
    /// Takes in what `key`'s requester says is left of its step's `timeout=` (#4664).
    pub(super) fn hear_time_left(&self, key: (EndpointId, u64), secs: u64, merging_secs: u64) {
        if let Some(task) = self.served.lock().unwrap().running.get_mut(&key) {
            task.time_left = Some(StepTime {
                left: Duration::from_secs(secs),
                merging: Duration::from_secs(merging_secs),
                at: tokio::time::Instant::now(),
            });
        }
    }

    /// What is left of step `task_id`'s `timeout=`: none without one, or when its requester
    /// didn't say, as one on an older release doesn't.
    pub(super) fn step_left(&self, id: &EndpointId, task_id: u64) -> Option<Duration> {
        let merges = self
            .pull_asks(id, task_id)
            .is_some_and(|asks| asks.merging.load(Ordering::SeqCst));
        let time = self
            .served
            .lock()
            .unwrap()
            .running
            .get(&(*id, task_id))?
            .time_left?;
        let more = if merges { time.merging } else { Duration::ZERO };
        Some((time.left + more).saturating_sub(time.at.elapsed().min(TIME_HEARD)))
    }

    /// Whether step `task_id` runs its checks after its model now, in time that its requester
    /// leaves out of its `timeout=` (#2004): while it merges, that time counts as merging.
    fn checks_uncounted(&self, id: &EndpointId, task_id: u64) -> bool {
        let last = self.last_progress.lock().unwrap();
        last.get(&(*id, task_id))
            .is_some_and(|last| last.phase == Phase::Checking && !last.merging)
    }

    /// Waits until step `task_id`'s `timeout=` is about to end the round that starts now, with
    /// enough of it left to keep the round's edits and report them (#4664): forever for a step
    /// without one, and never while its checks run in time that doesn't count. How long that
    /// took, in awake time.
    pub(super) async fn near_timeout(&self, id: &EndpointId, task_id: u64) -> Duration {
        let mut kept = None;
        let mut ran = Duration::ZERO;
        loop {
            let left = self
                .step_left(id, task_id)
                .filter(|_| !self.checks_uncounted(id, task_id));
            let asked = match left {
                Some(left) => {
                    let keep = *kept.get_or_insert(TIME_TO_KEEP.min(left / 2));
                    if left <= keep {
                        return ran;
                    }
                    (left - keep).clamp(Duration::from_millis(10), Duration::from_secs(1))
                }
                None => Duration::from_secs(1),
            };
            let start = tokio::time::Instant::now();
            tokio::time::sleep(asked).await;
            ran += counted(asked, start.elapsed());
        }
    }
}

/// How long a round is kept in [`RoundsLeft`], and in the profile ([`SavedRounds`]).
const KEEP_LEFT: Duration = Duration::from_secs(24 * 3600);

/// The rounds of [`RoundsLeft`] in the folder of an agent's profile, a file each: an upgrade
/// restarts the agent while a round waits for its sign-in, and the step that comes back then
/// has no other copy of work too large to hand on.
struct SavedRounds(PathBuf);

impl SavedRounds {
    fn path(&self, id: &EndpointId, url: &str) -> PathBuf {
        let name = crate::evidence::sha256_hex(format!("{id} {url}").as_bytes());
        self.0.join(format!("{name}.json"))
    }

    fn save(&self, id: &EndpointId, url: &str, round: &MovedRound) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(round)?;
        crate::store::write_atomic_private(&self.path(id, url), &bytes)
    }

    /// The round saved for `id`'s step on pull request `url`. Taken once.
    fn take(&self, id: &EndpointId, url: &str) -> anyhow::Result<Option<MovedRound>> {
        let path = self.path(id, url);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        std::fs::remove_file(&path)?;
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    /// Removes the files older than [`KEEP_LEFT`].
    fn drop_old(&self) {
        let old = |path: &Path| {
            let saved = path.metadata().and_then(|file| file.modified());
            saved.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= KEEP_LEFT))
        };
        for file in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if old(&file.path()) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

impl Inner {
    /// What step `task_id`'s round, waiting here for a sign-in that failed (#4476) or for its
    /// next try after a time limit (#4664), hands on as the step stops stays here too: its
    /// requester may never hear of it, and work too large to hand on goes nowhere, even when
    /// its round hadn't started again. `moved` is what it hands on. The step goes on with it if
    /// it comes back without it (see [`Self::round_left`]), also once this agent restarted.
    pub(super) fn keep_round_left(
        &self,
        id: &EndpointId,
        task_id: u64,
        moved: Option<&MovedRound>,
    ) {
        let (url, asks) = {
            let served = self.served.lock().unwrap();
            let Some((pull, _, asks)) = served.pulls.get(&(*id, task_id)) else {
                return;
            };
            (pull.url.clone(), Arc::clone(asks))
        };
        let too_large = asks
            .untaken()
            .filter(|round| round.patch.len() > MAX_PATCH_BYTES);
        let limited = asks.limited.swap(false, Ordering::SeqCst);
        if !asks.sign_in_over() && !limited && too_large.is_none() {
            return;
        }
        let round = moved
            .filter(|round| !round.patch.is_empty())
            .cloned()
            .or_else(|| asks.left_round(Handover::take_here))
            .or(too_large);
        let round = round.map(|round| MovedRound {
            pending: None,
            ..round
        });
        if let Some(saved) = self.saved_rounds() {
            saved.drop_old();
            if let Some(round) = &round
                && let Err(error) = saved.save(id, &url, round)
            {
                eprintln!("could not keep the changes of {url}'s round for a restart: {error:#}");
            }
        }
        let mut left = self.rounds_left.lock().unwrap();
        left.retain(|_, (since, _)| since.elapsed() < KEEP_LEFT);
        if let Some(round) = round {
            left.insert((*id, url), (Instant::now(), round));
        }
    }

    /// Where the rounds left here outlive this agent's restart: none without a profile it
    /// upgrades with, as no upgrade restarts it then.
    fn saved_rounds(&self) -> Option<SavedRounds> {
        let profile = self.upgrades.profile.as_ref()?;
        Some(SavedRounds(profile.dir.join("rounds-left")))
    }

    /// The round of pull request `url` that `id`'s step left here ([`Self::keep_round_left`]).
    /// Taken once.
    pub(super) fn round_left(&self, id: &EndpointId, url: &str) -> Option<MovedRound> {
        let saved = self.saved_rounds().and_then(|saved| {
            saved.drop_old();
            saved.take(id, url).unwrap_or_else(|error| {
                eprintln!("could not read the changes kept of {url}'s round: {error:#}");
                None
            })
        });
        let left = self
            .rounds_left
            .lock()
            .unwrap()
            .remove(&(*id, url.to_owned()));
        left.filter(|(since, _)| since.elapsed() < KEEP_LEFT)
            .map(|(_, round)| round)
            .or(saved)
    }

    /// What the requester of pull request step `task_id` asked of it, while it follows its
    /// pull request.
    pub(super) fn pull_asks(&self, id: &EndpointId, task_id: u64) -> Option<Arc<PullAsks>> {
        let served = self.served.lock().unwrap();
        let (_, _, asks) = served.pulls.get(&(*id, task_id))?;
        Some(Arc::clone(asks))
    }

    /// Record a continuation, the round's `continued`th, under the inputs it now answers,
    /// without applying a handover over the edits already in the worktree.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn carry_revised_round(
        &self,
        id: &EndpointId,
        task_id: u64,
        wt: &mut Worktree,
        head: &str,
        check: Option<&str>,
        threads: Vec<String>,
        continued: usize,
    ) {
        if let Some(asks) = self.pull_asks(id, task_id) {
            wt.hand_on(asks.begin_round(head, check, threads, continued));
        }
    }

    /// Stops the try of step `task_id`'s round on `head` (the CI fix of `check`, or a review
    /// round) while what its last try here kept can't be read: starting over would lose it
    /// (#4476). The round waits without using a try, and its requester still hears of the
    /// failed sign-in that try stopped for. [`Inner::carry_round`] goes on with it once it can
    /// be read.
    pub(super) fn kept_can_be_read(
        &self,
        id: &EndpointId,
        task_id: u64,
        head: &str,
        check: Option<&str>,
    ) -> anyhow::Result<()> {
        let Some(asks) = self.pull_asks(id, task_id) else {
            return Ok(());
        };
        let Some(path) = asks.unread_round(head, check) else {
            return Ok(());
        };
        let sign_in = asks.sign_in.lock().unwrap().clone();
        Err(UnreadStop {
            why: format!(
                "git can't read what the last try changed, which is kept in {}: make that folder \
                 readable again, or remove it to start over",
                path.display()
            ),
            sign_in: sign_in.filter(|sign_in| sign_in.failed),
        }
        .into())
    }

    /// Readies `wt` for pull request step `task_id`'s round (`round`, as its card names it) on
    /// `head` (#1600): the CI fix of `check`, or a review round of the threads whose latest
    /// comments are `threads`. If its requester stops the step to move it while the round
    /// runs, `wt` hands on what the round changed and hadn't committed. And the round goes on
    /// with what the peer the step moved from handed on for it, which this applies in `wt`:
    /// with that model's answer when it had finished, and the changes apply as they were, to
    /// the same threads. Without that, it goes on with what this peer's last try of the round
    /// on `head` kept when the machine stopped it, as its model timed out (#1677), applied the
    /// same way. None when nothing was handed on or kept for it, or it doesn't apply: the
    /// round starts over, and its card says why. The work may hold only the `.proofkin/` files
    /// this round may change now: those of its `pull_changes` and the owner's grants (`allow`,
    /// see [`Inner::round_files`]), never one only the stopped round was granted. `updates`
    /// takes over how often the round's model went on, whether its work applies or not.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn carry_round(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        round: &str,
        wt: &mut Worktree,
        head: &str,
        check: Option<&str>,
        threads: Vec<String>,
        (pull_changes, allow): (&[String], &[String]),
        updates: &mut CommentUpdates,
    ) -> Option<Handed> {
        let asks = self.pull_asks(id, task_id)?;
        // Taken before this round begins, as that replaces the last try's round.
        let kept = asks.take_kept();
        let handed = match asks.take_handed(head, check) {
            Some((from, moved)) => Some((from, moved, None)),
            None => kept
                .filter(|(_, moved)| moved.head == head && moved.check.as_deref() == check)
                .map(|(why, moved)| (self.name.clone(), moved, Some(why))),
        };
        if let Some((_, moved, _)) = &handed {
            updates.restore(moved.continued);
        }
        wt.hand_on(asks.begin_round(head, check, threads.clone(), updates.continued()));
        let (from, moved, stopped) = handed?;
        let whose = match &stopped {
            Some(_) => "its last try".to_owned(),
            None => format!("{from}'s round"),
        };
        let files = Workspace::new(&wt.path)
            .map_err(anyhow::Error::from)
            .and_then(|workspace| self.round_files(id, task_id, &workspace, pull_changes, allow))
            .map(|(files, _)| files)
            .unwrap_or_default();
        let applied = match apply_handed(wt, &moved.patch, &files).await {
            Ok(applied) => applied,
            Err(why) => {
                let note = format!(
                    "{round}: couldn't apply what {whose} changed and hadn't committed ({why}), \
                     so the round starts over"
                );
                self.pull_progress(id, task_id, opened, &note);
                return None;
            }
        };
        let answer = moved
            .answer
            .filter(|_| applied.conflicts.is_empty() && moved.threads == threads)
            .map(|output| Answer {
                output,
                model: moved.model,
                provider: moved.provider,
            });
        let next = if answer.is_some() {
            "its checks run on them again"
        } else {
            "its model goes on from them"
        };
        let when = match &stopped {
            Some(why) => format!("when {why}"),
            None => "before the step moved here".to_owned(),
        };
        let note =
            format!("{round}: applied what {whose} changed and hadn't committed {when}; {next}");
        self.pull_progress(id, task_id, opened, &note);
        let changes = match &answer {
            Some(_) => None,
            None => wt.diff_stat().await.ok(),
        };
        Some(Handed {
            from,
            stopped,
            answer,
            changes,
        })
    }
}
