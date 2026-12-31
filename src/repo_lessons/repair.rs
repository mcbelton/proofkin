//! Repairing a lessons pull request (#2816). When the boss follows its open lessons pull
//! request (see [`super::merge::follow`]) and finds failed checks, an open review thread or a
//! review asking for changes on a head that still changes only lines it proposed, it gives the
//! pull request one repair assignment: its owner's own peer that shares a folder linked to the
//! repository with pull request steps on follows it on its branch as a pull request step does,
//! with its CI-fix and review rounds and their trust rules ([`crate::pulls::LessonsRepair`]).
//!
//! The assignment is kept with the pull request ([`Repair`]): its worker, the head the boss
//! verified, its round, where it is, its failed tries and why it stopped. It is saved before
//! the task is sent, so that a restart rejoins the same task on the same worker rather than
//! sending another, and no second worker gets it: the boss waits up to [`AWAY`] for that worker
//! to connect again. Rounds are bounded ([`MAX_ROUNDS`]), as are the rounds that end without
//! changing the head ([`MAX_TRIES`], [`BACKOFF`] apart); then the boss stops, says why once,
//! and leaves it to its owner. So does a round that ends waiting for a person, such as on a
//! review thread its worker declined, or that its worker stopped on a rule. A commit someone
//! else pushes starts the tries over, never the rounds. A round that acted on nothing (#3188),
//! posting, pushing and re-running nothing at the head it was sent from, counts as none of the
//! rounds.
//!
//! Holds and the merge setting come first: a held pull request, or one of a repository whose
//! merge is off, gets no assignment. A repaired head is checked as any head is: it merges only
//! while it changes nothing but the lines the boss proposed (a repair adds no lesson), and
//! under `ask` its owner approves its merge at that head. A repair runs outside any plan run,
//! so nothing is gathered from it.
//!
//! The repository's [`RepairMode`] (#2889) says whether the boss starts rounds by itself:
//! under `automatic` it does, as above; under `ask` and `off` it starts none, and the pull
//! request's row says what needs a repair (`ask`) or only why it waits (`off`). In every mode,
//! while a repair is needed and none runs, its owner can ask for one round now
//! ([`repair_now`](super::repair_now)), with the worker they pick or the first that may repair
//! it. A peer that would be eligible but isn't marked theirs runs it only once they confirm it.
//! That round counts as any other toward [`MAX_ROUNDS`], and the checks above stay as they
//! are.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::merge::Followed;
use super::proposals::{LessonsPull, plural};
use super::{By, Opened, Store};
use crate::Profile;
use crate::github::Repo;

/// The most repair rounds the boss assigns one lessons pull request.
pub const MAX_ROUNDS: u32 = 5;
/// The most repair rounds in a row that end with the pull request's head as it was: then the
/// boss stops until someone else pushes to it.
pub const MAX_TRIES: u32 = 2;
/// How long, in seconds, the boss waits after a round that changed nothing, times the tries.
pub const BACKOFF: u64 = 30 * 60;
/// How long, in seconds, the boss waits for a round's worker to connect again, as after the
/// boss restarts, before it counts the round as ended: no other worker gets it meanwhile.
pub const AWAY: u64 = 2 * 60 * 60;
/// What a round's status says once the boss, back from a restart, rejoined it on its worker
/// (#2848).
const REJOINED: &str = ", rejoined after the boss restarted";
/// What a round's status says of its worker while the boss, back from a restart, waits for it
/// to connect again (#2848).
const WORKER_WAITS: &str = "it keeps the round running, waiting for the boss to come back";

/// Whether the boss starts a repository's lessons pull request repairs by itself (#2889),
/// kept with its merge setting ([`super::MergeMode`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepairMode {
    /// The boss assigns a worker when checks fail or a review asks for changes (#2816).
    #[default]
    Automatic,
    /// Nothing runs by itself: the row says what needs a repair, for its owner to ask for a
    /// round ([`super::repair_now`]).
    Ask,
    /// Nothing runs by itself, and the row says only why it waits, as before #2816.
    Off,
}

impl RepairMode {
    /// Whether it is `automatic`, the default.
    pub(super) fn is_automatic(&self) -> bool {
        *self == Self::Automatic
    }

    /// Its name: `automatic`, `ask` or `off`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }
}

/// The repair setting of linked repository `repo` of `profile`: `automatic` unless its owner
/// chose otherwise ([`set_repairs`]).
pub fn repairs_of(profile: &Profile, repo: &Repo) -> Result<RepairMode> {
    Ok(Store::read(&profile.dir, repo)?.repairs)
}

/// Sets whether the boss starts linked repository `repo`'s lessons pull request repairs by
/// itself to `mode`, as `by` asked from `from` (the command line, the web UI), and audits it:
/// whether it changed. A round that runs goes on.
pub fn set_repairs(
    profile: &Profile,
    repo: &Repo,
    mode: RepairMode,
    by: &By,
    from: &str,
) -> Result<bool> {
    let changed = Store::update(&profile.dir, repo, |store| {
        let changed = store.repairs != mode;
        store.repairs = mode;
        changed
    })?;
    if changed {
        super::proposals::audit(
            profile,
            repo,
            by,
            "",
            format!(
                "development lessons pull request repairs of {} set to {} by {} from {from}",
                repo.slug,
                mode.name(),
                by.name
            ),
        );
    }
    Ok(changed)
}

/// Its owner's ask to repair a lessons pull request now, with one round (#2889, see
/// [`super::repair_now`]).
#[derive(Debug, Clone, Default)]
pub struct RepairAsk {
    /// The worker they picked, by name or endpoint id; none: the first that may repair it.
    pub worker: Option<String>,
    /// They confirmed their pick though it isn't theirs.
    pub confirmed: bool,
}

/// What became of its owner's ask to repair a lessons pull request now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Its round started: its worker's name, and which round it is.
    Started { worker: String, round: u32 },
    /// No round started, and why; `confirm`: the worker they picked isn't theirs, and runs
    /// it once they confirm it.
    Refused { why: String, confirm: bool },
}

impl Answer {
    fn refused(why: impl Into<String>) -> Self {
        Self::Refused {
            why: why.into(),
            confirm: false,
        }
    }
}

/// What a worker that isn't its owner's own does with a round they confirm it for (#2889).
pub const NOT_YOURS_DOES: &str = "it pushes to the lessons pull request's branch with its own \
     GitHub account, under the lessons-only scope checks and the merge gate";

/// What a lessons pull request needs repaired, as GitHub says (see
/// [`super::Readiness::Repair`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Needs {
    /// Its head.
    pub(crate) head: String,
    /// How many review threads are open, and whether a review asks for changes.
    pub(crate) threads: usize,
    pub(crate) changes_requested: bool,
    /// When its CI failed on its head: the names of its failing checks, each on one line (none
    /// when GitHub named none). Its owner is told once per head (#2810).
    pub(crate) failing: Option<Vec<String>>,
}

impl Needs {
    fn why(&self) -> String {
        let mut reasons = Vec::new();
        if self.threads > 0 {
            reasons.push(plural(
                self.threads,
                "review thread open",
                "review threads open",
            ));
        }
        if self.changes_requested {
            reasons.push("a review asks for changes".into());
        }
        if self.failing.is_some() || reasons.is_empty() {
            reasons.push(crate::github::CHECKS_FAILED.into());
        }
        reasons.join("; ")
    }

    /// What the row says before a worker takes the round.
    fn waiting(&self, mode: RepairMode) -> String {
        let why = self.why();
        match mode {
            RepairMode::Ask => format!(
                "{why}: the boss repairs it only when you ask (repairs: ask): Address now on its \
                 row runs a round"
            ),
            RepairMode::Off if self.threads > 0 => format!("{why}: waiting for you (repairs off)"),
            RepairMode::Automatic if self.threads > 0 => {
                format!("{why}: waiting for a repair round")
            }
            _ => why,
        }
    }

    /// A look that can't start a new round must still report one already in progress.
    fn without_assignment(&self, mode: RepairMode, repair: Option<&Repair>) -> String {
        if let Some(r) = repair {
            if matches!(r.state, RepairState::Assigned | RepairState::Running) {
                return format!(
                    "{}: {} repairs it (round {} of {MAX_ROUNDS})",
                    self.why(),
                    r.worker,
                    r.round
                );
            }
            if let Some(blocker) = &r.blocker {
                return format!("{}: left to you: {blocker}", self.why());
            }
        }
        self.waiting(mode)
    }
}

/// Where a repair assignment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairState {
    /// Saved, and sent or being sent to its worker.
    Assigned,
    /// Its worker reports progress.
    Running,
    /// Its round ended: the boss counts it when it next looks.
    Ended,
    /// Counted: the next round may start.
    Waiting,
    /// The boss stopped repairing it: see [`Repair::blocker`].
    Blocked,
}

/// A lessons pull request's repair assignment (see the module's docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    /// Its worker's name on the allowlist.
    pub worker: String,
    /// Its worker's endpoint id.
    pub worker_id: String,
    /// The task its worker runs, saved before it is sent (0 in an assignment saved before
    /// then).
    #[serde(default)]
    pub task: u64,
    /// The head the boss verified when it assigned its round, or the head its round ended
    /// waiting for a person at.
    pub head: String,
    /// Its rounds so far, the current one included.
    pub round: u32,
    /// Its rounds in a row that ended without changing the head.
    #[serde(default)]
    pub tries: u32,
    pub state: RepairState,
    /// What its worker last said, or how its round ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    /// Why the boss stopped repairing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
    /// Not before then (Unix seconds) does its next round start.
    #[serde(default)]
    pub retry_unix: u64,
    /// Since when (Unix seconds) its running round's worker isn't connected; 0 while it is.
    #[serde(default)]
    pub away_unix: u64,
    /// Its owner confirmed its worker, which isn't theirs, for its round (#2889): it may go on
    /// with that round after a restart, and gets no other by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed: bool,
    /// When (Unix seconds) the boss, back from a restart, rejoined its running round on its
    /// worker (#2848); 0 if it hasn't.
    #[serde(default)]
    pub rejoined_unix: u64,
    /// Why its worker refused to push a round's change, as it said (#3032), until a round
    /// pushes: the next round is told it ([`request`]), and its row says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refusal: Option<String>,
    /// Its owner asked for its round now, with Address now (#3188): its worker addresses every
    /// open review thread the round acts on, those an earlier round tried included.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
    /// Its last round acted on nothing and changed nothing (#3188): it posted, pushed and
    /// re-ran nothing at the head it was sent from, so it used up none of the rounds, and
    /// [`round`](Self::round) counts only those before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idle: bool,
    /// The boss stopped repairing a compaction while its round still ran: that round's worker
    /// may still push until the round ends, so no other agent may act on it before (#4732).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
    /// When its state last changed (Unix seconds).
    pub at_unix: u64,
}

/// A peer that may repair a lessons pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub name: String,
    pub id: String,
}

/// The first condition a peer misses to repair a repository's lessons pull request now
/// (#2854), in the order they are checked: a peer that shares no folder linked to the
/// repository is named for that first, as nothing else about it matters to the repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Misses {
    /// The pull request's repair worker, which isn't connected now.
    NotConnected,
    /// It shares no folder linked to the repository.
    NoFolder,
    /// It isn't its owner's own: not marked theirs, not their digital worker, and it proved
    /// none of their GitHub accounts ([`crate::trust::TrustStore::owns`]).
    NotYours,
    /// It doesn't say its release, or runs one older than
    /// [`crate::pulls::LESSONS_REPAIR_SINCE`], which doesn't know the repair.
    Older,
    /// It is paused, or its owner stopped it taking new work.
    Paused,
    /// It doesn't serve Copilot, which runs every round.
    NoCopilot,
    /// Its linked folder has pull request steps off.
    PullRequestsOff,
    /// Its linked folder has no worktrees.
    NoWorktrees,
    /// Its linked folder is shared read-only.
    ReadOnly,
    /// Its slots are taken and its queue is full: it refuses a new task now.
    NoFreeSlot,
}

/// How to make a peer the owner's own, and what that grants it, for a peer that isn't
/// (#2854): the boss never changes it.
const MAKE_YOURS: &str = "mark it yours in Settings › Peers and allowlist (proofkin peers \
     allow <peer> --own), or have it prove one of your GitHub accounts (proofkin peers mine); \
     that grants it what your own peers get, such as Microsoft 365 as you, knowledge topics and \
     MCP servers, so the boss never does it by itself";

/// A peer, and whether it may repair a repository's lessons pull request now (#2854).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// Its name on the allowlist.
    pub name: String,
    /// Its endpoint id.
    pub id: String,
    /// The folder it shares linked to the repository that comes nearest to the repair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The first condition it misses; none when it may repair it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub misses: Option<Misses>,
    /// For one that isn't its owner's own ([`Misses::NotYours`]), the first other condition it
    /// misses: none when its owner may confirm it for a round they ask for (#2889).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Misses>,
}

impl Candidate {
    fn worker(&self) -> Worker {
        Worker {
            name: self.name.clone(),
            id: self.id.clone(),
        }
    }

    /// Whether it misses only being its owner's own: they may confirm it for a round they ask
    /// for (#2889).
    pub fn confirmable(&self) -> bool {
        self.misses == Some(Misses::NotYours) && self.otherwise.is_none()
    }

    /// Whether it may go on with a round it was sent before, which its owner `confirmed` it
    /// for though it isn't theirs: a full queue holds that round already.
    fn may_rejoin(&self, confirmed: bool) -> bool {
        let free = |misses| matches!(misses, None | Some(Misses::NoFreeSlot));
        free(self.misses)
            || confirmed && self.misses == Some(Misses::NotYours) && free(self.otherwise)
    }

    /// What it misses, in words after its name: "may repair it" when it misses nothing. One
    /// that misses only being its owner's says how to make it theirs. Whether a round can run
    /// on it now depends on its pull request, so the page says that (#3995).
    pub fn said(&self) -> String {
        let folder = self.folder.as_deref().unwrap_or("a folder linked to it");
        match self.misses {
            None => format!("may repair it, sharing {folder}"),
            Some(misses) => {
                let what = said(misses, false, folder);
                match self.otherwise {
                    Some(otherwise) => format!("{what}, and {}", said(otherwise, false, folder)),
                    None if self.confirmable() => format!("{what}: {MAKE_YOURS}"),
                    None => what,
                }
            }
        }
    }
}

/// What peers that miss `misses` do, after their names (`many`: more than one), with `folder`,
/// the folder they share linked to the repository.
fn said(misses: Misses, many: bool, folder: &str) -> String {
    let (one, more) = match misses {
        Misses::NotConnected => ("isn't connected", "aren't connected"),
        Misses::NoFolder => (
            "shares no folder linked to it",
            "share no folder linked to it",
        ),
        Misses::NotYours => {
            return format!(
                "{} {folder} but {} yours",
                if many { "share" } else { "shares" },
                if many { "aren't" } else { "isn't" }
            );
        }
        Misses::Older => {
            return format!(
                "{} older than {}",
                if many {
                    "run releases"
                } else {
                    "runs a release"
                },
                crate::pulls::LESSONS_REPAIR_SINCE
            );
        }
        Misses::Paused => ("is paused", "are paused"),
        Misses::NoCopilot => ("doesn't serve Copilot", "don't serve Copilot"),
        Misses::PullRequestsOff | Misses::NoWorktrees | Misses::ReadOnly => {
            let how = match misses {
                Misses::PullRequestsOff => {
                    "with pull request steps off (proofkin share pull-requests <folder>)"
                }
                Misses::NoWorktrees => "without worktrees",
                _ => "read-only",
            };
            return format!("{} {folder} {how}", if many { "share" } else { "shares" });
        }
        Misses::NoFreeSlot => (
            "has no free slot: its queue is full",
            "have no free slot: their queues are full",
        ),
    };
    (if many { more } else { one }).to_owned()
}

/// `list` in words: "a", "a and b", "a, b and c", or "a, b and 6 others".
fn names(list: &[&str]) -> String {
    match list {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] if list.len() <= 3 => format!("{} and {last}", first.join(", ")),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// `peers`, the connected peers as [`Workers::peers`] says, with lessons pull request's repair
/// `repair`'s worker as not connected when it isn't among them; those that may repair it
/// first, then those nearest to it (#2854).
fn candidates(mut peers: Vec<Candidate>, repair: Option<&Repair>) -> Vec<Candidate> {
    if let Some(r) = repair
        && !r.worker_id.is_empty()
        && !peers.iter().any(|peer| peer.id == r.worker_id)
    {
        peers.push(Candidate {
            name: r.worker.clone(),
            id: r.worker_id.clone(),
            folder: None,
            misses: Some(Misses::NotConnected),
            otherwise: None,
        });
    }
    peers.sort_by_key(|peer| peer.misses.map(std::cmp::Reverse));
    peers
}

/// What each of `peers` misses, in words: those that miss the same together, by name.
fn conditions(peers: &[&Candidate]) -> Vec<String> {
    let mut kinds: Vec<(Misses, Option<Misses>)> = peers
        .iter()
        .filter_map(|peer| Some((peer.misses?, peer.otherwise)))
        .collect();
    kinds.sort();
    kinds.dedup();
    let mut parts = Vec::new();
    for (misses, otherwise) in kinds {
        let missing: Vec<&Candidate> = peers
            .iter()
            .copied()
            .filter(|peer| peer.misses == Some(misses) && peer.otherwise == otherwise)
            .collect();
        let folder = missing[0]
            .folder
            .as_deref()
            .filter(|first| {
                missing
                    .iter()
                    .all(|peer| peer.folder.as_deref() == Some(first))
            })
            .unwrap_or("a folder linked to it");
        let named: Vec<&str> = missing.iter().map(|peer| peer.name.as_str()).collect();
        let many = named.len() > 1;
        let mut part = format!("{} {}", names(&named), said(misses, many, folder));
        if let Some(otherwise) = otherwise {
            part.push_str(&format!(", and {}", said(otherwise, many, folder)));
        }
        parts.push(part);
    }
    parts
}

/// Why no worker can repair a lessons pull request that `why`, not even with a round its owner
/// confirms, with `peers` (see [`candidates`]): for each one that shares a folder linked to the
/// repository, or is its repair's worker, what it misses; with none, how to add one.
fn no_worker(why: &str, peers: &[Candidate]) -> String {
    let (others, near): (Vec<&Candidate>, Vec<&Candidate>) = peers
        .iter()
        .partition(|peer| peer.misses == Some(Misses::NoFolder));
    let others = others.len();
    let mut parts = conditions(&near);
    if parts.is_empty() {
        return format!(
            "{why}; no worker can repair it: share a folder linked to it with pull request steps \
             on (proofkin share pull-requests <folder>) from your own peer, at {} or later, and \
             keep it connected",
            crate::pulls::LESSONS_REPAIR_SINCE
        );
    }
    if others > 0 {
        parts.push(format!(
            "{others} other connected {} no folder linked to it",
            if others == 1 {
                "peer shares"
            } else {
                "peers share"
            }
        ));
    }
    format!("{why}; no worker can repair it: {}", parts.join("; "))
}

/// What a lessons pull request that `needs` a repair waits for when none of its owner's own
/// `peers` can run it, and whether that is the owner's choice of a worker (#3995): another peer
/// can run a round they confirm, so it names that lightest action first, then marking a peer
/// theirs. Otherwise no worker can repair it, and why ([`no_worker`]).
fn unassigned(
    needs: &Needs,
    mode: RepairMode,
    peers: &[Candidate],
    repair: Option<&Repair>,
) -> (String, bool) {
    let peers = candidates(peers.to_vec(), repair);
    let last = repair.map(|r| r.worker_id.as_str());
    let mut picks = peers.iter().filter(|peer| peer.confirmable());
    let pick = picks
        .clone()
        .find(|peer| Some(peer.id.as_str()) == last)
        .or_else(|| picks.next());
    let Some(pick) = pick else {
        return (no_worker(&needs.waiting(mode), &peers), false);
    };
    // The last round's worker, gone, isn't the owner's own when they confirmed it.
    let confirmed = repair.is_some_and(|r| r.confirmed);
    let own: Vec<&Candidate> = peers
        .iter()
        .filter(|peer| match peer.misses {
            None | Some(Misses::NoFolder | Misses::NotYours) => false,
            Some(Misses::NotConnected) => !confirmed,
            Some(_) => true,
        })
        .collect();
    let own = if own.is_empty() {
        String::new()
    } else {
        format!(" ({})", conditions(&own).join("; "))
    };
    let then = if mode.is_automatic() {
        "so repairs start by themselves"
    } else {
        "so Address now… needs no confirmation"
    };
    let text = format!(
        "{}: none of your own workers can repair it by itself{own}. Address now… runs one round \
         on a worker you pick, such as {}, after you confirm; or mark a peer yours {then} (that \
         also grants it Microsoft 365 as you, knowledge topics and MCP servers)",
        needs.why(),
        pick.name
    );
    (text, true)
}

/// Every peer that might repair `repo`'s lessons pull request, whose repair is `repair`, and
/// the first condition each misses (see [`candidates`]), as the Lessons pull requests rows
/// show them (#2854).
pub fn repair_candidates(
    workers: &dyn Workers,
    repo: &Repo,
    repair: Option<&Repair>,
) -> Vec<Candidate> {
    candidates(workers.peers(repo), repair)
}

/// The boss's peers, for repairs. The web UI's are its agent's; tests fake them.
pub trait Workers: Send + Sync {
    /// Every connected peer, and the first condition each misses to repair `repo`'s pull
    /// requests now (see [`Misses`]). One that misses none is its owner's own, shares a folder
    /// linked to it with pull request steps on, worktrees and edit access, serves Copilot,
    /// isn't paused, has a free slot, and runs [`crate::pulls::LESSONS_REPAIR_SINCE`] or later.
    fn peers(&self, repo: &Repo) -> Vec<Candidate>;
    /// Its owner's own connected peers that may go on with a round of `repo`'s repairs they
    /// already run, sent before this process restarted (#2848): one paused for new work, say,
    /// still answers for the round it runs. Those of [`Self::peers`] that may repair it, or
    /// whose queue is full, unless said otherwise.
    fn rejoinable(&self, repo: &Repo) -> Vec<Worker> {
        self.peers(repo)
            .iter()
            .filter(|peer| peer.may_rejoin(false))
            .map(Candidate::worker)
            .collect()
    }
    /// Whether repair task `task` runs, as this process sent or rejoined it.
    fn live(&self, task: u64) -> bool;
    /// A new task id, kept across restarts as task ids are, for a round it sends next: the
    /// boss saves it with the round before it sends it, so a restart rejoins that task.
    fn reserve(&self) -> u64;
    /// Sends `worker` round `round` of lessons pull request `pull` of `repo` from `head` as
    /// task `task`; with `rejoin`, the task it sent before this process restarted, which it
    /// waits for again with the same request. Its progress goes to [`progress`], and its end
    /// to [`ended`].
    #[allow(clippy::too_many_arguments)]
    fn assign(
        &self,
        profile: &Profile,
        repo: &Repo,
        pull: &LessonsPull,
        worker: &Worker,
        head: &str,
        round: u32,
        task: u64,
        rejoin: bool,
    ) -> Result<()>;
    /// Lets go of repair task `task`, which this process named to its worker after a restart
    /// for it to keep running (#2848), now that no round waits for it: its worker, if
    /// connected, stops it.
    fn release(&self, _task: u64) {}
    /// What each connected peer says of the compactions it opened (#4732), its owner's own or
    /// not: none for one that has said nothing on its connection.
    fn opened(&self) -> Vec<Opened> {
        Vec::new()
    }
}

/// What following a pull request that needs repairs does next.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Waits, because of the words; and says the other once, if any.
    Wait(String, Option<String>),
    /// Waits for its owner to choose a worker for a round, because of the words, said once
    /// (#3995).
    Choose(String),
    /// Sends `worker` round `round` from `head`, or rejoins `task`, sent from `head`.
    Send {
        worker: Worker,
        round: u32,
        head: String,
        task: Option<u64>,
    },
    /// Refuses its owner's ask for a round, leaving its row as it is (see [`Answer`]).
    Refused { why: String, confirm: bool },
}

impl Next {
    fn refused(why: String) -> Self {
        Self::Refused {
            why,
            confirm: false,
        }
    }
}

/// What a round sent before this process restarted, `r`, does at `now` with the workers that
/// may go on with it, `rejoinable`, and the connected `peers` (#2816): the same worker goes on
/// with it, once it is connected again, and no other worker gets it meanwhile, up to [`AWAY`];
/// then it ends.
enum Kept {
    /// Its worker is connected: the boss rejoins it there.
    Rejoin(Worker),
    /// Its worker isn't connected yet, and keeps the round running meanwhile (#2848).
    Away,
    /// It ended: its worker didn't connect again in time.
    Gone,
}

fn kept(r: &mut Repair, rejoinable: &[Worker], peers: &[Candidate], now: u64) -> Kept {
    if r.task != 0 {
        // One its owner confirmed though it isn't theirs goes on with it too (#2889).
        let worker = rejoinable
            .iter()
            .find(|w| w.id == r.worker_id)
            .cloned()
            .or_else(|| {
                peers
                    .iter()
                    .find(|peer| peer.id == r.worker_id && peer.may_rejoin(r.confirmed))
                    .map(Candidate::worker)
            });
        if let Some(worker) = worker {
            r.away_unix = 0;
            r.rejoined_unix = now;
            return Kept::Rejoin(worker);
        }
        if r.away_unix == 0 {
            r.away_unix = now;
        }
        if now < r.away_unix + AWAY {
            return Kept::Away;
        }
    }
    r.away_unix = 0;
    if r.unfinished {
        r.unfinished = false;
        return Kept::Gone;
    }
    r.state = RepairState::Ended;
    r.progress = Some(format!("{} isn't connected to go on with it", r.worker));
    r.at_unix = now;
    Kept::Gone
}

/// What lessons pull request `pull` of `repo`, which `needs` repairs, does next, at `now`,
/// with its repair assignment `repair`, which this edits, the connected `peers` (see
/// [`Workers::peers`]), and those that may go on with a round they run, `rejoinable`: as the
/// repository's repair setting `mode` says, or the round its owner `asked` for now (#2889).
#[allow(clippy::too_many_arguments)]
fn decide(
    repair: &mut Option<Repair>,
    needs: &Needs,
    peers: &[Candidate],
    rejoinable: &[Worker],
    live: impl Fn(u64) -> bool,
    now: u64,
    mode: RepairMode,
    asked: Option<&RepairAsk>,
) -> Next {
    let reason = needs.why();
    if let Some(r) = repair.as_mut() {
        let pushed = r.head != needs.head;
        if r.state == RepairState::Blocked
            && !r.unfinished
            && (pushed || asked.is_some())
            && r.round < MAX_ROUNDS
        {
            // Someone else pushed, or its owner asks for a round: the boss tries again, once the
            // round before ended.
            *r = Repair {
                head: needs.head.clone(),
                tries: 0,
                state: RepairState::Waiting,
                blocker: None,
                retry_unix: 0,
                at_unix: now,
                ..r.clone()
            };
        }
        match r.state {
            RepairState::Blocked => {
                let why = r.blocker.clone().unwrap_or_default();
                return Next::Wait(format!("{reason}: left to you: {why}"), Some(why));
            }
            RepairState::Assigned | RepairState::Running if live(r.task) => {
                let doing = r
                    .progress
                    .as_ref()
                    .map_or(String::new(), |p| format!(": {p}"));
                let rejoined = if r.rejoined_unix == 0 { "" } else { REJOINED };
                return Next::Wait(
                    format!(
                        "{reason}: {} repairs it (round {} of {MAX_ROUNDS}){rejoined}{doing}{}",
                        r.worker,
                        r.round,
                        refusal_note(r)
                    ),
                    None,
                );
            }
            RepairState::Assigned | RepairState::Running => {
                // Sent before this process restarted (see `kept`).
                match kept(r, rejoinable, peers, now) {
                    Kept::Rejoin(worker) => {
                        // The same request as it was sent, from the head it was sent from:
                        // its worker answers a different one as a new task.
                        return Next::Send {
                            worker,
                            round: r.round,
                            head: r.head.clone(),
                            task: Some(r.task),
                        };
                    }
                    Kept::Away => {
                        return Next::Wait(
                            format!(
                                "{reason}: {} repairs it (round {} of {MAX_ROUNDS}): {WORKER_WAITS}; \
                                 waiting for it to connect again",
                                r.worker, r.round
                            ),
                            None,
                        );
                    }
                    Kept::Gone => {}
                }
            }
            RepairState::Waiting if r.head != needs.head => {
                // Someone else pushed while it waited: its tries start over, not its rounds.
                r.head = needs.head.clone();
                r.tries = 0;
                r.retry_unix = 0;
            }
            RepairState::Ended | RepairState::Waiting => {}
        }
        if r.state == RepairState::Ended {
            if r.head == needs.head {
                r.tries += 1;
                r.retry_unix = r.at_unix + BACKOFF * u64::from(r.tries);
            } else {
                // Its round pushed: the refusal before it is answered.
                r.tries = 0;
                r.retry_unix = 0;
                r.last_refusal = None;
            }
            r.state = RepairState::Waiting;
            r.head = needs.head.clone();
        }
        let blocker = if r.tries >= MAX_TRIES && asked.is_none() {
            let last = r.progress.as_deref().unwrap_or("it changed nothing");
            Some(format!(
                "{} repair rounds in a row left its head as it was ({last}): fix it yourself, \
                 or push a commit to it for the boss to try again",
                r.tries
            ))
        } else if r.round >= MAX_ROUNDS {
            Some(format!(
                "the boss stopped repairing it after {MAX_ROUNDS} rounds ({reason}): fix it yourself"
            ))
        } else {
            None
        };
        if let Some(blocker) = blocker {
            r.state = RepairState::Blocked;
            r.blocker = Some(blocker.clone());
            r.at_unix = now;
            return Next::Wait(format!("{reason}: left to you: {blocker}"), Some(blocker));
        }
        // While only a worker its owner confirms can run it, no next round starts by itself.
        let retries = peers.iter().any(|peer| peer.misses.is_none())
            || !peers.iter().any(Candidate::confirmable);
        if now < r.retry_unix && asked.is_none() && mode.is_automatic() && retries {
            return Next::Wait(
                format!(
                    "{reason}: the last repair round left it as it was; the boss tries again in {} min",
                    (r.retry_unix - now).div_ceil(60)
                ),
                None,
            );
        }
    }
    let Some(asked) = asked else {
        return match mode {
            RepairMode::Automatic => match first_eligible(peers, repair.as_ref()) {
                Some(worker) => start(repair, worker, needs, now, false, false),
                None => match unassigned(needs, mode, peers, repair.as_ref()) {
                    (why, true) => Next::Choose(why),
                    (why, false) => Next::Wait(why.clone(), Some(why)),
                },
            },
            RepairMode::Ask => {
                let why = needs.waiting(mode);
                Next::Wait(why.clone(), Some(why))
            }
            // Only why it waits, as before #2816.
            RepairMode::Off => Next::Wait(needs.waiting(mode), None),
        };
    };
    let (worker, confirmed) = match &asked.worker {
        None => match first_eligible(peers, repair.as_ref()) {
            Some(worker) => (worker, false),
            None => return Next::refused(unassigned(needs, mode, peers, repair.as_ref()).0),
        },
        Some(picked) => {
            let Some(peer) = peers
                .iter()
                .find(|peer| peer.name == *picked || peer.id == *picked)
            else {
                return Next::refused(format!("{picked} isn't connected"));
            };
            if peer.misses.is_none() {
                (peer.worker(), false)
            } else if peer.confirmable() {
                if !asked.confirmed {
                    return Next::Refused {
                        why: format!(
                            "{} isn't yours: confirm it for this round, and {NOT_YOURS_DOES}. Or \
                             {MAKE_YOURS}",
                            peer.name
                        ),
                        confirm: true,
                    };
                }
                (peer.worker(), true)
            } else if let (Some(Misses::NotYours), Some(otherwise)) = (peer.misses, peer.otherwise)
            {
                let folder = peer.folder.as_deref().unwrap_or("a folder linked to it");
                return Next::refused(format!(
                    "{} isn't yours, and {}",
                    peer.name,
                    said(otherwise, false, folder)
                ));
            } else {
                return Next::refused(format!("{} {}", peer.name, peer.said()));
            }
        }
    };
    start(repair, worker, needs, now, confirmed, true)
}

/// The first of `peers` that may repair a lessons pull request whose repair is `repair`: its
/// last round's worker first.
fn first_eligible(peers: &[Candidate], repair: Option<&Repair>) -> Option<Worker> {
    let prefer = repair.map(|r| r.worker_id.as_str());
    let mut eligible = peers.iter().filter(|peer| peer.misses.is_none());
    eligible
        .clone()
        .find(|w| Some(w.id.as_str()) == prefer)
        .or_else(|| eligible.next())
        .map(Candidate::worker)
}

/// Starts `repair`'s next round, which `needs`, on `worker` at `now`; `confirmed`: its owner
/// confirmed that worker, which isn't theirs; `asked`: its owner asked for it now (#3188).
fn start(
    repair: &mut Option<Repair>,
    worker: Worker,
    needs: &Needs,
    now: u64,
    confirmed: bool,
    asked: bool,
) -> Next {
    let (round, tries) = repair.as_ref().map_or((0, 0), |r| (r.round, r.tries));
    let last_refusal = repair.as_ref().and_then(|r| r.last_refusal.clone());
    *repair = Some(Repair {
        worker: worker.name.clone(),
        worker_id: worker.id.clone(),
        task: 0,
        head: needs.head.clone(),
        round: round + 1,
        tries,
        state: RepairState::Assigned,
        progress: None,
        blocker: None,
        retry_unix: 0,
        away_unix: 0,
        confirmed,
        rejoined_unix: 0,
        last_refusal,
        asked,
        idle: false,
        unfinished: false,
        at_unix: now,
    });
    Next::Send {
        worker,
        round: round + 1,
        head: needs.head.clone(),
        task: None,
    }
}

/// Edits lessons pull request `number` of `repo`, if it is still the open one.
fn edit<T>(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    change: impl FnOnce(&mut LessonsPull) -> T,
) -> Result<Option<T>> {
    Store::update(&profile.dir, repo, |store| {
        store
            .pull
            .as_mut()
            .filter(|pull| pull.number == number)
            .map(change)
    })
}

/// Edits round `round` of lessons pull request `number`'s repair, if it is still on it.
fn on_round(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    round: u32,
    change: impl FnOnce(&mut Repair),
) -> Result<()> {
    edit(profile, repo, number, |pull| {
        if let Some(repair) = pull.repair.as_mut().filter(|r| r.round == round) {
            let before = repair.state;
            change(repair);
            // A later look may already have found the head ready, held or checking.
            if before != repair.state && pull.following.needs_repair() {
                let why = match (repair.state, &repair.blocker) {
                    (RepairState::Ended, _) => {
                        "repair round ended: waiting for the boss to check GitHub again".into()
                    }
                    (RepairState::Blocked, Some(why)) => format!("left to you: {why}"),
                    _ => return,
                };
                wait(pull, why, false);
            }
        }
    })?;
    Ok(())
}

/// What the boss read of a compaction at the head it checked, which its repair needs name.
pub(super) struct Checked {
    /// The lines the compaction rewrote, as they are at that head.
    pub(super) rewritten: Vec<super::Lesson>,
    pub(super) size_warning: String,
}

/// Follows lessons pull request `pull` of `repo`, which `needs` repairs, at `now`, with
/// `workers`, or none (it then waits for its owner, as before #2816): assigns it as the
/// repository's repair setting says as it saves the assignment, or the round its owner `asked`
/// for (#2889), waits for its worker, or stops (see the module's docs). A new round of a
/// compaction, which `checked` is of, may change only the lines it rewrote as they are at the
/// head that `needs` names; a rejoined one keeps those it was sent. What it said, and, when its
/// owner asked, what became of their ask.
#[allow(clippy::too_many_arguments)]
pub(super) fn needed(
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    workers: Option<&dyn Workers>,
    asked: Option<&RepairAsk>,
    needs: &Needs,
    checked: Option<Checked>,
    now: u64,
) -> Result<Followed> {
    let Some(workers) = workers else {
        Store::update(&profile.dir, repo, |store| {
            if let Some(open) = store
                .pull
                .as_mut()
                .filter(|open| open.number == pull.number)
            {
                wait(
                    open,
                    needs.without_assignment(store.repairs, open.repair.as_ref()),
                    false,
                );
            }
        })?;
        return Ok(Followed {
            answer: asked.map(|_| Answer::refused("this boss has no workers to repair it")),
            ..Followed::default()
        });
    };
    let peers = workers.peers(repo);
    let rejoinable = workers.rejoinable(repo);
    let number = pull.number;
    if super::takeover::withdrawn(profile, repo, number, Some(workers))? {
        return Ok(Followed::default());
    }
    let next = Store::update(&profile.dir, repo, |store| {
        // The setting as it is now: one its owner changed while the boss looked starts nothing.
        let mode = store.repairs;
        // Nor does it start one if another agent may act on the pull request by now (#4732).
        let open =
            (store.pull.as_mut()).filter(|open| open.number == number && !open.is_anothers())?;
        let before = open.repair.clone();
        // A round sent before a restart that its worker may still keep running (#2848).
        let waited = |repair: &Option<Repair>| {
            repair
                .as_ref()
                .filter(|r| r.runs())
                .map(|r| r.task)
                .filter(|&task| task != 0 && !workers.live(task))
        };
        let kept_before = waited(&open.repair);
        let next = decide(
            &mut open.repair,
            needs,
            &peers,
            &rejoinable,
            |t| workers.live(t),
            now,
            mode,
            asked,
        );
        let (send, told, answer) = match next {
            Next::Refused { why, confirm } => {
                // Keep the assignment (including any block), but not a stale approval ask.
                open.repair = before;
                let kept = open.repair.as_ref();
                let going = kept.is_some_and(|r| {
                    matches!(r.state, RepairState::Assigned | RepairState::Running)
                        || r.blocker.is_some()
                });
                let (row, choose) =
                    if mode.is_automatic() && !going && first_eligible(&peers, kept).is_none() {
                        unassigned(needs, mode, &peers, kept)
                    } else {
                        (needs.without_assignment(mode, kept), false)
                    };
                wait(open, row, choose);
                (None, None, Some(Answer::Refused { why, confirm }))
            }
            Next::Choose(why) => {
                wait(open, why.clone(), true);
                (None, tell_once(open, repo, why), None)
            }
            Next::Wait(why, say) => {
                // What its owner asked for can't start: why it waits says why.
                let answer = asked.map(|_| Answer::refused(why.clone()));
                wait(open, why, false);
                let told = say.and_then(|say| tell_once(open, repo, say));
                (None, told, answer)
            }
            Next::Send {
                worker,
                round,
                head,
                task,
            } => {
                let told_why = open.repair.as_ref().map(refusal_note).unwrap_or_default();
                wait(
                    open,
                    format!(
                        "{}: {} repairs it (round {round} of {MAX_ROUNDS}){}{told_why}",
                        needs.why(),
                        worker.name,
                        if task.is_some() { REJOINED } else { "" }
                    ),
                    false,
                );
                let answer = asked.map(|_| match task {
                    Some(_) => Answer::refused(format!(
                        "{} goes on with round {round} of {MAX_ROUNDS}",
                        worker.name
                    )),
                    None => Answer::Started {
                        worker: worker.name.clone(),
                        round,
                    },
                });
                let told = task.is_none().then(|| {
                    format!(
                        "Lessons pull request {} of {}: {}: the boss asked {} to repair it{} \
                         (round {round} of {MAX_ROUNDS}){told_why}",
                        open.url,
                        repo.slug,
                        needs.why(),
                        worker.name,
                        if asked.is_some() {
                            ", as you asked"
                        } else {
                            ""
                        }
                    )
                });
                // A new round's task is saved with it before it is sent: a restart, even one
                // before it was sent, rejoins that task rather than sending another.
                let rejoin = task.is_some();
                let task = task.unwrap_or_else(|| {
                    let id = workers.reserve();
                    if let Some(r) = open.repair.as_mut() {
                        r.task = id;
                    }
                    id
                });
                (Some((worker, round, head, task, rejoin)), told, answer)
            }
        };
        let starts = matches!(&send, Some((.., rejoin)) if !rejoin);
        // A round that goes on compares with the commit it started from.
        let settled = open
            .repair
            .as_ref()
            .is_some_and(|r| r.head == needs.head && (starts || !r.runs()));
        if let Some(checked) = checked.filter(|_| settled) {
            // The round before may have pushed this head and ended while the boss looked, or
            // been lost: saved with what the repair does next, or the next look would take the
            // head for someone else's push (#4460).
            if open.commit != needs.head {
                open.commit = needs.head.clone();
                open.size_warning = checked.size_warning;
            }
            if open.opened_by.is_none() {
                store.compaction.pushed(&open.branch, &needs.head);
            }
            if starts {
                open.rewritten = checked.rewritten;
            }
        }
        // Computed after a refused ask put its repair back as it was, as it then lets go of
        // nothing.
        let after = open.repair.as_ref().filter(|r| r.runs()).map(|r| r.task);
        let released = kept_before.filter(|&task| after != Some(task));
        Some((send, told, answer, released, open.clone()))
    })?;
    let Some((send, told, mut answer, released, open)) = next else {
        return Ok(Followed::default());
    };
    if let Some(task) = released {
        workers.release(task);
    }
    let mut followed = Followed::default();
    followed.said.extend(told);
    if let Some((worker, round, head, task, rejoin)) = send
        && let Err(error) =
            workers.assign(profile, repo, &open, &worker, &head, round, task, rejoin)
    {
        let why = super::line(&format!("{error:#}"));
        if answer.is_some() {
            answer = Some(Answer::refused(format!(
                "{} couldn't be sent round {round}: {why}",
                worker.name
            )));
        }
        ended(profile, repo, pull.number, round, Err(why), now)?;
    }
    followed.answer = answer;
    Ok(followed)
}

/// Goes on with lessons pull request `pull` of `repo`'s round sent before this process
/// restarted, at `now`, with `workers` (#2848), whatever GitHub says of the pull request
/// meanwhile: its worker may have ended it while the boss was away, leaving the pull request
/// ready or waiting for its checks, with no repair needed for [`needed`] to rejoin it. Its
/// worker, once connected, is waited for again; one that doesn't connect within [`AWAY`] ends
/// it (see [`Kept`]).
pub(super) fn recover(
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    workers: Option<&dyn Workers>,
    now: u64,
) -> Result<()> {
    let Some(workers) = workers else {
        return Ok(());
    };
    let kept_round = |repair: &Option<Repair>| {
        repair
            .as_ref()
            .filter(|r| r.runs() && !workers.live(r.task))
            .map(|r| (r.task, r.round))
    };
    let Some((task, round)) = kept_round(&pull.repair) else {
        return Ok(());
    };
    let rejoinable = workers.rejoinable(repo);
    let peers = workers.peers(repo);
    let next = edit(profile, repo, pull.number, |open| {
        // Another look may have gone on with it meanwhile.
        if kept_round(&open.repair) != Some((task, round)) {
            return None;
        }
        let r = open.repair.as_mut()?;
        let kept = kept(r, &rejoinable, &peers, now);
        let head = r.head.clone();
        Some((kept, head, open.clone()))
    })?
    .flatten();
    match next {
        Some((Kept::Rejoin(worker), head, open)) => {
            if let Err(error) =
                workers.assign(profile, repo, &open, &worker, &head, round, task, true)
            {
                let why = super::line(&format!("{error:#}"));
                ended(profile, repo, pull.number, round, Err(why), now)?;
            }
        }
        // Its worker, if it connects, is told to stop the round the boss no longer waits for.
        Some((Kept::Gone, ..)) if task != 0 => workers.release(task),
        Some(_) | None => {}
    }
    Ok(())
}

/// What to tell the owner of lessons pull request `pull` of `repo`'s repair, `say`: none when it
/// was the last thing told of it.
fn tell_once(pull: &mut LessonsPull, repo: &Repo, say: String) -> Option<String> {
    pull.following
        .tell(format!("repair: {say}"))
        .then(|| format!("Lessons pull request {} of {}: {say}", pull.url, repo.slug))
}

/// It isn't ready to merge, because of `why`, as [`super::merge`] waits; `choose`: it waits for
/// its owner to choose a worker for its repair (#3995).
fn wait(pull: &mut LessonsPull, why: String, choose: bool) {
    let following = &mut pull.following;
    following.choose_worker = choose;
    following.repairing = Some(why.clone());
    following.waiting = Some(why);
    following.ready = None;
    following.asking = None;
}

/// What a round's row says of the refusal its round was told (#3032): which lesson line broke
/// which rule, as its worker said; nothing without one.
fn refusal_note(r: &Repair) -> String {
    r.last_refusal
        .as_deref()
        .map(|why| format!("; the last round's change wasn't pushed: {why}"))
        .unwrap_or_default()
}

/// What round `round` of lessons pull request `pull`'s repair asks its worker, from `head`:
/// its pull request step's ask, and its prompt. Only what the boss saved with the round goes
/// into it, so that a restart rejoins the round with the same request (#2848); that includes
/// why its worker refused an earlier round's change, which the round is told (#3032), and
/// whether its owner asked for it with Address now, which addresses every open review thread
/// again (#3188).
pub(crate) fn request(
    pull: &LessonsPull,
    head: &str,
    round: u32,
) -> (crate::pulls::PullRequestAsk, String) {
    let last_refusal = pull.repair.as_ref().and_then(|r| r.last_refusal.clone());
    let asked = pull.repair.as_ref().is_some_and(|r| r.asked);
    let mut prompt = format!(
        "Repair lessons pull request {} on its branch {}: fix its failed checks and answer its \
         review threads, changing only the Lessons section of {}, and adding no lesson",
        pull.url, pull.branch, pull.file
    );
    if let Some(why) = &last_refusal {
        prompt.push_str(&format!(
            ". The last round's change wasn't pushed: {why}. Make a change that passes that check"
        ));
    }
    let ask = crate::pulls::PullRequestAsk {
        branch: pull.branch.clone(),
        commit: head.to_owned(),
        title: format!("Repair lessons pull request #{}", pull.number),
        signoffs: Vec::new(),
        reviewers: Vec::new(),
        // The boss updates it with its base itself, keeping its lines.
        update_off: true,
        comments_off: false,
        ci_off: false,
        ci_cancel_off: false,
        draft: false,
        labels: Vec::new(),
        retry_profile: None,
        takeover: None,
        // The boss merges it as the repository's merge setting says, never the step.
        boss_merges: false,
        people: crate::pulls::approvals::PeopleAsk::Now,
        requester_github: None,
        copilot_review: false,
        work_item: None,
        supersedes: Vec::new(),
        lessons: Some(Box::new(crate::pulls::LessonsRepair {
            pull: crate::pulls::retry::PullRef {
                number: pull.number,
                url: pull.url.clone(),
            },
            file: pull.file.clone(),
            head: head.to_owned(),
            round,
            // Those it rejected left the pull request's lessons as it removed their lines. A
            // compaction has only the lines it rewrote.
            lessons: if pull.compaction {
                pull.rewritten.clone()
            } else {
                pull.lessons.clone()
            },
            exact: pull.compaction,
            last_refusal,
            asked,
        })),
        description: None,
    };
    (ask, prompt)
}

/// Saves what round `round` of lessons pull request `number`'s repair reports: `text`.
pub fn progress(profile: &Profile, repo: &Repo, number: u64, round: u32, text: &str) -> Result<()> {
    on_round(profile, repo, number, round, |r| {
        if matches!(r.state, RepairState::Assigned | RepairState::Running) {
            r.state = RepairState::Running;
            r.progress = Some(super::line(text)).filter(|text| !text.is_empty());
        }
    })
}

/// Saves that round `round` of lessons pull request `number`'s repair ended at `now`: its
/// worker's step finished, with what it answered, or why it failed. The boss counts it when it
/// next looks.
pub fn ended(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    round: u32,
    outcome: std::result::Result<String, String>,
    now: u64,
) -> Result<()> {
    on_round(profile, repo, number, round, |r| {
        if r.unfinished {
            // The boss stopped repairing it before: why stays its blocker.
            r.unfinished = false;
            r.away_unix = 0;
        } else if matches!(r.state, RepairState::Assigned | RepairState::Running) {
            r.state = RepairState::Ended;
            r.away_unix = 0;
            r.at_unix = now;
            let why = match outcome {
                Ok(said) => {
                    // It waits for a person, such as on a thread it declined (#2816): that is
                    // the blocker, until someone pushes to it.
                    if let Some((head, waits)) = crate::pulls::lessons_waited(&said) {
                        // A round that acted on nothing at the head it was sent from used up
                        // none of the repair's rounds (#3188).
                        let (idle, waits) = crate::pulls::lessons_idle(waits);
                        let idle = idle && r.head == head;
                        let waits = super::line(waits);
                        if r.head != head {
                            // Its round pushed before it waited.
                            r.last_refusal = None;
                        }
                        r.state = RepairState::Blocked;
                        r.head = head.to_owned();
                        r.idle = idle;
                        if idle {
                            r.round = r.round.saturating_sub(1);
                            r.progress = Some(format!("its round acted on nothing: {waits}"));
                            r.blocker = Some(format!(
                                "{}'s round acted on nothing and changed nothing, so it used up \
                                 none of the repair's rounds ({} of {MAX_ROUNDS} used); it waits \
                                 for you: {waits}",
                                r.worker, r.round
                            ));
                            return;
                        }
                        r.progress = Some(format!("its round waits for a person: {waits}"));
                        r.blocker = Some(format!("{}'s round waits for you: {waits}", r.worker));
                        return;
                    }
                    // What its round ended on, as its step's last paragraph says.
                    let last = said.rsplit("\n\n").next().unwrap_or_default();
                    if let Some(last) = Some(super::line(last)).filter(|last| !last.is_empty()) {
                        r.progress = Some(last);
                    }
                    // A round that acted on nothing at the head it was sent from, though it
                    // ends ready, used up none of the repair's rounds either (#3188).
                    if crate::pulls::lessons_ready_idle(&said).is_some_and(|head| head == r.head) {
                        r.round = r.round.saturating_sub(1);
                        r.idle = true;
                    }
                    return;
                }
                Err(why) => why,
            };
            // Its worker stopped on a rule (#2816): what it says is the blocker, until someone
            // else pushes to the pull request.
            if let Some(at) = why.find(crate::pulls::LESSONS_BLOCKED) {
                let blocker = super::line(&why[at + crate::pulls::LESSONS_BLOCKED.len()..]);
                // It refused the round's change (#3032): the next round is told why.
                if let Some(refusal) = blocker
                    .strip_prefix(crate::pulls::LESSONS_REFUSED)
                    .filter(|refusal| !refusal.trim().is_empty())
                {
                    r.last_refusal = Some(refusal.to_owned());
                }
                r.state = RepairState::Blocked;
                r.progress = Some(format!("its worker stopped: {blocker}"));
                r.blocker = Some(format!("{} stopped repairing it: {blocker}", r.worker));
                return;
            }
            r.progress = Some(format!("it failed: {}", super::line(&why)));
        }
    })
}

/// Stops lessons pull request `number`'s repair because of `why`, if it has one: the boss
/// leaves it to its owner. A round of it sent before this process restarted, which `workers`
/// named to its worker to keep (#2848), is let go of. A compaction's round goes on to its end
/// instead ([`Repair::unfinished`]): the agent that opened it may act on it only then (#4732).
pub(super) fn block(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    why: &str,
    now: u64,
    workers: Option<&dyn Workers>,
) -> Result<()> {
    let round = edit(profile, repo, number, |pull| {
        let r = pull.repair.as_mut()?;
        let task = r.runs().then_some(r.task);
        r.unfinished = pull.compaction && task.is_some();
        r.state = RepairState::Blocked;
        r.blocker = Some(why.to_owned());
        r.at_unix = now;
        task.filter(|_| !r.unfinished)
    })?
    .flatten();
    if let (Some(workers), Some(task)) = (workers, round)
        && task != 0
        && !workers.live(task)
    {
        workers.release(task);
    }
    Ok(())
}

/// Lets go of the round of lessons pull request `pull`'s repair sent before this process
/// restarted, which `workers` named to its worker to keep (#2848), now that `pull` merged or
/// closed: its worker, if connected, stops it.
pub(super) fn closed(pull: &LessonsPull, workers: Option<&dyn Workers>) {
    let Some(workers) = workers else { return };
    if let Some(r) = &pull.repair
        && r.runs()
        && r.task != 0
        && !workers.live(r.task)
    {
        workers.release(r.task);
    }
}

impl Repair {
    /// Whether its worker may still act on its round, also once the boss stopped repairing it.
    pub(super) fn runs(&self) -> bool {
        self.unfinished || matches!(self.state, RepairState::Assigned | RepairState::Running)
    }

    pub(crate) fn waited(&self, now: u64) -> bool {
        self.runs() && self.task != 0 && (self.away_unix == 0 || now < self.away_unix + AWAY)
    }
}

/// The repair rounds the lessons pull requests of the repositories linked to `profile` still
/// wait for at `now` (#2848), by their worker's endpoint id: each sent before this process
/// started, and not yet past [`AWAY`] without its worker. The boss names them to their worker
/// as it connects, so it keeps each running until the boss rejoins it.
pub fn waited(profile: &Profile, now: u64) -> Vec<(String, u64)> {
    let Ok(repos) = crate::github::RepoStore::load(&profile.repos_path()) else {
        return Vec::new();
    };
    repos
        .repos
        .iter()
        .filter_map(|repo| Store::read(&profile.dir, repo).ok()?.pull?.repair)
        .filter(|r| r.waited(now))
        .map(|r| (r.worker_id, r.task))
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use super::super::merge::{GRACE, MergeMode, approve, hold};
    use super::super::proposals::{
        By, REMOVED, Tend, commit_file, repair_now_with, tend_scoped, tend_with, tending,
    };
    use super::super::tests::{FakeGithub, Gathering, gathering, run_git};
    use super::super::{Cited, Lesson};
    use super::*;

    const SKILL: &str = ".proofkin/skills/app-dev.md";
    const URL: &str = "https://github.com/acme/app/pull/31";
    const TEXTS: [&str; 5] = [
        "Sum totals in integer cents: floats round, and the totals tests compare exact amounts.",
        "Regenerate the report fixtures whenever the report's format changes: the snapshot tests \
         compare them byte for byte.",
        "Commit Cargo.lock with every dependency change: CI builds with --locked and fails.",
        "Run clippy with -D warnings before pushing: CI treats every warning as an error.",
        "Build paths with Path::join, never with slashes: the Windows job fails on them.",
    ];
    /// The lessons of a pull request like #2806, whose skill-links check fails: its second
    /// lesson names a skill file the repository hasn't.
    const LINKED: [&str; 5] = [
        TEXTS[0],
        "Bump a release gate's version when its feature ships, as skills/release-gates.md says: \
         older peers refuse the new calls.",
        TEXTS[2],
        TEXTS[3],
        TEXTS[4],
    ];
    /// The words of [`LINKED`]'s second lesson that name the missing skill.
    const BROKEN_LINK: &str = ", as skills/release-gates.md says:";
    const ASKS: &str = "Lessons pull request https://github.com/acme/app/pull/31 of acme/app is ready: approve \
         its merge in the web UI";

    fn boss() -> By {
        By {
            name: "boss".into(),
            id: "boss-id".into(),
        }
    }

    fn worker(name: &str) -> Worker {
        Worker {
            name: name.into(),
            id: format!("{name}-id"),
        }
    }

    /// An assignment a test's workers were sent: worker, round, task rejoined, head.
    type Sent = (String, u32, Option<u64>, String);

    /// The boss's peers, as a test sets them: who may repair, the others with what they miss,
    /// which tasks run, each assignment sent, and the task its round saved when each was sent.
    #[derive(Default)]
    pub(in crate::repo_lessons) struct FakeWorkers {
        eligible: Mutex<Vec<Worker>>,
        others: Mutex<Vec<Candidate>>,
        /// Those that may go on with a round they run, if not those eligible.
        rejoinable: Mutex<Option<Vec<Worker>>>,
        live: Mutex<HashSet<u64>>,
        sent: Mutex<Vec<Sent>>,
        saved: Mutex<Vec<Option<u64>>>,
        reserved: std::sync::atomic::AtomicU64,
        released: Mutex<Vec<u64>>,
        /// The request each assignment sent, as its worker gets it ([`request`]).
        pub(in crate::repo_lessons) requests: Mutex<Vec<(crate::pulls::PullRequestAsk, String)>>,
        /// What the connected peers say they opened.
        pub(in crate::repo_lessons) opened: Mutex<Vec<Opened>>,
    }

    impl FakeWorkers {
        pub(in crate::repo_lessons) fn with(names: &[&str]) -> Self {
            let workers = Self::default();
            *workers.eligible.lock().unwrap() = names.iter().map(|name| worker(name)).collect();
            workers
        }

        pub(in crate::repo_lessons) fn sent(&self) -> Vec<(String, u32, Option<u64>, String)> {
            self.sent.lock().unwrap().clone()
        }

        /// Task `task`, sent through another `FakeWorkers`, runs.
        pub(in crate::repo_lessons) fn runs(&self, task: u64) {
            self.live.lock().unwrap().insert(task);
        }
    }

    impl Workers for FakeWorkers {
        fn peers(&self, _repo: &Repo) -> Vec<Candidate> {
            let eligible = self.eligible.lock().unwrap().clone();
            eligible
                .into_iter()
                .map(|worker| Candidate {
                    name: worker.name,
                    id: worker.id,
                    folder: Some("app".into()),
                    misses: None,
                    otherwise: None,
                })
                .chain(self.others.lock().unwrap().iter().cloned())
                .collect()
        }

        fn rejoinable(&self, _repo: &Repo) -> Vec<Worker> {
            let rejoinable = self.rejoinable.lock().unwrap().clone();
            rejoinable.unwrap_or_else(|| self.eligible.lock().unwrap().clone())
        }

        fn live(&self, task: u64) -> bool {
            self.live.lock().unwrap().contains(&task)
        }

        fn reserve(&self) -> u64 {
            100 + self
                .reserved
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }

        fn assign(
            &self,
            profile: &Profile,
            repo: &Repo,
            pull: &LessonsPull,
            worker: &Worker,
            head: &str,
            round: u32,
            task: u64,
            rejoin: bool,
        ) -> Result<()> {
            self.requests
                .lock()
                .unwrap()
                .push(request(pull, head, round));
            let saved = Store::read(&profile.dir, repo)?
                .pull
                .and_then(|pull| pull.repair)
                .map(|r| r.task);
            self.saved.lock().unwrap().push(saved);
            let mut sent = self.sent.lock().unwrap();
            sent.push((
                worker.name.clone(),
                round,
                rejoin.then_some(task),
                head.to_owned(),
            ));
            self.live.lock().unwrap().insert(task);
            Ok(())
        }

        fn release(&self, task: u64) {
            self.released.lock().unwrap().push(task);
        }

        fn opened(&self) -> Vec<Opened> {
            self.opened.lock().unwrap().clone()
        }
    }

    /// Five lessons wait for acme/app, which opens lessons pull request #31 at `now` with
    /// them: its branch.
    async fn opened(g: &Gathering, github: &FakeGithub, now: u64) -> String {
        opened_with(g, github, now, TEXTS).await
    }

    /// As [`opened`], with lessons that say `texts`.
    async fn opened_with(g: &Gathering, github: &FakeGithub, now: u64, texts: [&str; 5]) -> String {
        let five: Vec<Lesson> = (0..5u64)
            .map(|n| Lesson {
                id: format!("{n:016x}"),
                text: texts[n as usize].to_owned(),
                evidence: vec![Cited {
                    pull_request: 20 + n,
                    round: "ci-1".into(),
                    commit: "d4".repeat(20),
                }],
                run: "run-0".into(),
                at_unix: now,
                review_trusted: None,
            })
            .collect();
        Store::update(&g.profile.dir, &g.repo, |store| store.lessons = five).unwrap();
        let said = tend_with(
            github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            MergeMode::Ask,
            now,
        )
        .await
        .unwrap();
        assert_eq!(said.len(), 1, "{said:?}");
        github.opened()[0].branch.clone()
    }

    async fn tend(
        g: &Gathering,
        github: &FakeGithub,
        workers: &FakeWorkers,
        mode: MergeMode,
        now: u64,
    ) -> Vec<String> {
        let workers: &dyn Workers = workers;
        tend_with(
            github,
            Some(workers),
            &g.profile,
            &g.repo,
            &boss(),
            mode,
            now,
        )
        .await
        .unwrap()
    }

    fn open_pull(g: &Gathering) -> LessonsPull {
        Store::read(&g.profile.dir, &g.repo).unwrap().pull.unwrap()
    }

    fn repair(g: &Gathering) -> Repair {
        open_pull(g).repair.expect("it has a repair assignment")
    }

    fn listed(g: &Gathering) -> crate::repo_lessons::OpenPull {
        crate::repo_lessons::listing(&g.profile, &g.repo)
            .unwrap()
            .pull_request
            .unwrap()
    }

    #[tokio::test]
    async fn a_new_lessons_pull_waits_for_checks_before_the_first_look() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        opened(&g, &github, crate::runs::unix_now()).await;
        let pull = listed(&g);
        assert_eq!(
            pull.waiting.as_deref(),
            Some("waiting for GitHub checks to finish")
        );
        assert_eq!(open_pull(&g).following.waiting, pull.waiting);
        assert!(!pull.repair_needed && pull.repair.is_none() && !pull.asking);
    }

    #[tokio::test]
    async fn an_open_review_thread_waits_for_the_owner_or_goes_to_a_repair_round() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        github.ready(31, "threads");
        for mode in [RepairMode::Off, RepairMode::Ask, RepairMode::Automatic] {
            set_repairs(&g.profile, &g.repo, mode, &owner(), "the web UI").unwrap();
            tend(&g, &github, &workers, MergeMode::Ask, now).await;
            let pull = listed(&g);
            assert!(pull.repair_needed && !pull.asking);
            let why = pull.waiting.unwrap();
            assert!(why.starts_with("1 review thread open: "), "{why}");
            if mode.is_automatic() {
                assert!(why.contains("laptop repairs it (round 1 of 5)"), "{why}");
                assert_eq!(pull.repair.unwrap().state, RepairState::Assigned);
            } else {
                let action = if mode == RepairMode::Ask {
                    "only when you ask"
                } else {
                    "waiting for you"
                };
                assert!(why.contains(action), "{why}");
                assert!(pull.repair.is_none() && workers.sent().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn pull_only_looks_start_one_repair_then_ask_for_the_repaired_head() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        let by = boss();
        let look = |at| {
            tend_scoped(
                &github,
                Some(&workers),
                &g.profile,
                &g.repo,
                &by,
                Tend::Pull(31),
                at,
            )
        };
        github.ready(31, "checking");
        look(now + 1).await.unwrap();
        assert!(workers.sent().is_empty());
        github.ready(31, "threads");
        look(now + 2).await.unwrap();
        assert_eq!(workers.sent().len(), 1);
        assert_eq!(repair(&g).state, RepairState::Assigned);
        assert!(!listed(&g).asking);

        let fixed = push_empty(&g, &github, &branch).await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 3).unwrap();
        github.ready(31, "checking");
        look(now + 4).await.unwrap();
        assert!(!listed(&g).asking);
        github.ready(31, "ready");
        let (said, _) = look(now + 5).await.unwrap();
        assert!(said.iter().any(|s| s.contains("approve its merge")));
        assert_eq!(listed(&g).asked, Some(fixed));
        assert!(look(now + 6).await.unwrap().0.is_empty());
        assert_eq!(workers.sent().len(), 1);
    }

    #[tokio::test]
    async fn a_repaired_head_waits_for_checks_then_for_approval_not_another_repair() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        github.ready(31, "threads");
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let fixed = push_empty(&g, &github, &branch).await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now).unwrap();
        github.ready(31, "checking");
        tend(&g, &github, &workers, MergeMode::Ask, now + 1).await;
        let checking = listed(&g);
        assert_eq!(
            checking.waiting.as_deref(),
            Some("repaired head: waiting for GitHub checks to finish")
        );
        assert!(!checking.repair_needed && !checking.asking);
        github.ready(31, "ready");
        tend(&g, &github, &workers, MergeMode::Ask, now + 2).await;
        let ready = listed(&g);
        assert_eq!(
            ready.waiting.as_deref(),
            Some("ready: waiting for your approval")
        );
        assert!(ready.asking && !ready.repair_needed);
        assert_eq!(ready.asked, Some(fixed));
        assert_eq!(ready.repair.unwrap().state, RepairState::Ended);
        assert_eq!(workers.sent().len(), 1);
    }

    /// Someone pushes a commit to `branch` that changes nothing in it: its new head.
    async fn push_empty(g: &Gathering, github: &FakeGithub, branch: &str) -> String {
        let head = github.branch(branch).unwrap();
        let tree = format!("{head}^{{tree}}");
        let commit = run_git(
            &g.repo.path,
            &["commit-tree", &tree, "-p", &head, "-m", "Retry"],
        )
        .await;
        github.pushed_by_other(branch, &commit);
        commit
    }

    /// Someone pushes a commit to `branch` whose development skill is its skill as `change`
    /// makes it, and whose `others` files say what they give: its new head.
    async fn push_skill(
        g: &Gathering,
        github: &FakeGithub,
        branch: &str,
        change: impl FnOnce(&str) -> String,
        others: &[(&str, &str)],
    ) -> String {
        let mut head = github.branch(branch).unwrap();
        let skill = run_git(&g.repo.path, &["show", &format!("{head}:{SKILL}")]).await;
        let changed = change(&skill);
        assert_ne!(changed, skill, "the change changes the skill");
        head = commit_file(&g.profile, &g.repo, &head, SKILL, &changed, "Repair")
            .await
            .unwrap();
        for (path, text) in others {
            head = commit_file(&g.profile, &g.repo, &head, path, text, "Repair")
                .await
                .unwrap();
        }
        github.pushed_by_other(branch, &head);
        head
    }

    /// The development skill at commit `commit`.
    async fn skill_at(g: &Gathering, commit: &str) -> String {
        run_git(&g.repo.path, &["show", &format!("{commit}:{SKILL}")]).await
    }

    /// Its owner, approving from the web UI.
    fn owner() -> By {
        By {
            name: "alice".into(),
            id: "alice-id".into(),
        }
    }

    #[tokio::test]
    async fn a_failing_lessons_pull_request_is_assigned_once_and_a_restart_rejoins_its_worker() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        // Opened before #2816, as one already open at the upgrade is: no assignment yet.
        assert!(open_pull(&g).repair.is_none());
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop", "desktop"]);
        let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: failed GitHub checks need to be fixed: \
                 the boss asked laptop to repair it (round 1 of {MAX_ROUNDS})"
            )]
        );
        assert_eq!(workers.sent(), [("laptop".into(), 1, None, head.clone())]);
        let assigned = repair(&g);
        assert_eq!(
            (
                assigned.worker.as_str(),
                assigned.task,
                assigned.round,
                assigned.state
            ),
            ("laptop", 100, 1, RepairState::Assigned)
        );
        assert_eq!(assigned.head, head);

        // While its task runs, no other worker gets it, however often the boss looks.
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 60)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 1);
        progress(
            &g.profile,
            &g.repo,
            31,
            1,
            "fixing the failed check docs-lint",
        )
        .unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        let pull = open_pull(&g);
        assert_eq!(pull.repair.as_ref().unwrap().state, RepairState::Running);
        assert_eq!(
            pull.following.waiting.as_deref(),
            Some(
                "failed GitHub checks need to be fixed: laptop repairs it (round 1 of 5): fixing \
                 the failed check docs-lint"
            )
        );

        // After a restart, nothing runs in this process, and its worker isn't connected yet: no
        // other worker gets it, no round is used and nothing is said.
        let starting = FakeWorkers::with(&["desktop"]);
        assert!(
            tend(&g, &github, &starting, MergeMode::Ask, now + 150)
                .await
                .is_empty()
        );
        assert!(starting.sent().is_empty());
        let away = repair(&g);
        assert_eq!(
            (away.state, away.round, away.tries, away.away_unix),
            (RepairState::Running, 1, 0, now + 150)
        );
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some(
                "failed GitHub checks need to be fixed: laptop repairs it (round 1 of 5): it \
                 keeps the round running, waiting for the boss to come back; waiting for it to \
                 connect again"
            )
        );
        // #2848: the boss names it to its worker as it connects, for the worker to keep it.
        assert_eq!(waited(&g.profile, now + 150), [("laptop-id".into(), 100)]);

        // Once it is, the same task on the same worker is waited for again, even with another
        // worker listed first, and no round is used.
        let restarted = FakeWorkers::with(&["desktop", "laptop"]);
        assert!(
            tend(&g, &github, &restarted, MergeMode::Ask, now + 180)
                .await
                .is_empty()
        );
        assert_eq!(restarted.sent(), [("laptop".into(), 1, Some(100), head)]);
        let rejoined = repair(&g);
        assert_eq!(
            (rejoined.round, rejoined.away_unix, rejoined.rejoined_unix),
            (1, 0, now + 180)
        );
        // Rejoined as the boss first looks (#2848), it says what its worker last said.
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some(
                "failed GitHub checks need to be fixed: laptop repairs it (round 1 of 5), \
                 rejoined after the boss restarted: fixing the failed check docs-lint"
            )
        );
        assert!(
            tend(&g, &github, &restarted, MergeMode::Ask, now + 240)
                .await
                .is_empty()
        );
        assert_eq!(restarted.sent().len(), 1);
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some(
                "failed GitHub checks need to be fixed: laptop repairs it (round 1 of 5), \
                 rejoined after the boss restarted: fixing the failed check docs-lint"
            )
        );
        assert!(restarted.released.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rounds_that_leave_the_head_as_it_was_stop_with_a_blocker_until_someone_pushes() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now).unwrap();

        // Its head is as it was: the boss waits before it tries again.
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 60)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 1);
        let waiting = repair(&g);
        assert_eq!((waiting.tries, waiting.state), (1, RepairState::Waiting));
        assert!(
            open_pull(&g)
                .following
                .waiting
                .unwrap()
                .contains("the last repair round left it as it was; the boss tries again in")
        );
        tend(&g, &github, &workers, MergeMode::Ask, now + BACKOFF).await;
        assert_eq!(workers.sent().len(), 2);
        assert_eq!(repair(&g).round, 2);

        // A second round that fails stops it, said once, and nothing more is sent.
        let failed = "the step stopped: the model found no fix".to_owned();
        ended(&g.profile, &g.repo, 31, 2, Err(failed), now + BACKOFF).unwrap();
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 9 * BACKOFF).await;
        let blocker = "2 repair rounds in a row left its head as it was (it failed: the step \
                       stopped: the model found no fix): fix it yourself, or push a commit to it \
                       for the boss to try again";
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {blocker}")]
        );
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);
        assert_eq!(blocked.blocker.as_deref(), Some(blocker));
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 99 * BACKOFF)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 2);

        // Its owner pushes: the boss tries again from that head, with the rounds it has left.
        let pushed = push_empty(&g, &github, &branch).await;
        tend(&g, &github, &workers, MergeMode::Ask, now + 100 * BACKOFF).await;
        assert_eq!(workers.sent()[2], ("laptop".into(), 3, None, pushed));
        let again = repair(&g);
        assert_eq!((again.round, again.tries, again.blocker), (3, 0, None));
    }

    #[tokio::test]
    async fn a_worker_that_stops_on_a_lessons_rule_blocks_the_repair_with_its_reason() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let why = format!(
            "pull request step failed: {}its round changed files other than the development \
             skill: `src/lib.rs`",
            crate::pulls::LESSONS_BLOCKED
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now).unwrap();
        let blocker = "laptop stopped repairing it: its round changed files other than the \
                       development skill: `src/lib.rs`";
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);
        assert_eq!(blocked.blocker.as_deref(), Some(blocker));

        // Said once, at once rather than after its tries, and no other round is sent.
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 60).await;
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {blocker}")]
        );
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 99 * BACKOFF)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 1);

        // A person's push lets the boss try again from that head.
        let pushed = push_empty(&g, &github, &branch).await;
        tend(&g, &github, &workers, MergeMode::Ask, now + 100 * BACKOFF).await;
        assert_eq!(workers.sent()[1], ("laptop".into(), 2, None, pushed));
    }

    /// A round whose change its worker refused (#3032) blocks the repair with the refusal,
    /// which names the lesson and by how much it broke the rule; the next round, here asked for
    /// with Address now, is told it in its request and prompt, its row says it, and a restart
    /// rejoins it with the same request. Once a round pushes, the next one isn't told it.
    #[tokio::test]
    async fn lessons_next_round_told_last_refusal() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let told = |workers: &FakeWorkers, n: usize| {
            let (ask, prompt) = workers.requests.lock().unwrap()[n].clone();
            (ask.lessons.unwrap().last_refusal, prompt)
        };
        let asked = |workers: &FakeWorkers, n: usize| {
            let (ask, _) = workers.requests.lock().unwrap()[n].clone();
            ask.lessons.unwrap().asked
        };
        let (first, prompt) = told(&workers, 0);
        assert_eq!(first, None);
        assert!(!prompt.contains("wasn't pushed"), "{prompt}");
        assert!(!asked(&workers, 0), "an automatic round isn't asked for");

        let refusal = "lesson 4's new line has 412 characters; the limit is 300";
        let why = format!(
            "pull request step failed: {}{}{refusal}",
            crate::pulls::LESSONS_BLOCKED,
            crate::pulls::LESSONS_REFUSED
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now).unwrap();
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);
        assert_eq!(blocked.last_refusal.as_deref(), Some(refusal));
        let blocker =
            format!("laptop stopped repairing it: its round's change wasn't pushed: {refusal}");
        assert_eq!(blocked.blocker.as_deref(), Some(blocker.as_str()));
        tend(&g, &github, &workers, MergeMode::Ask, now + 60).await;
        assert_eq!(
            open_pull(&g).following.waiting,
            Some(format!("1 review thread open: left to you: {blocker}"))
        );

        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now + 120).await;
        assert_eq!(
            answer,
            Answer::Started {
                worker: "laptop".into(),
                round: 2
            }
        );
        let (second, prompt) = told(&workers, 1);
        assert_eq!(second.as_deref(), Some(refusal));
        assert!(asked(&workers, 1), "Address now asks for every open thread");
        assert!(
            prompt.ends_with(&format!(
                ". The last round's change wasn't pushed: {refusal}. Make a change that passes \
                 that check"
            )),
            "{prompt}"
        );
        assert_eq!(
            open_pull(&g).following.waiting,
            Some(format!(
                "1 review thread open: laptop repairs it (round 2 of 5); \
                 the last round's change wasn't pushed: {refusal}"
            ))
        );

        // A restart rejoins round 2 with the very request it was sent.
        let restarted = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &restarted, MergeMode::Ask, now + 180).await;
        assert_eq!(restarted.sent()[0].2, Some(101));
        assert_eq!(
            restarted.requests.lock().unwrap()[0],
            workers.requests.lock().unwrap()[1]
        );

        // Round 2 pushes and ends: round 3 isn't told the refusal it answered.
        let pushed = push_empty(&g, &github, &branch).await;
        ended(&g.profile, &g.repo, 31, 2, Ok("Pushed".into()), now + 240).unwrap();
        tend(&g, &github, &restarted, MergeMode::Ask, now + 300).await;
        assert_eq!(restarted.sent()[1], ("laptop".into(), 3, None, pushed));
        assert_eq!(repair(&g).last_refusal, None);
        let (third, prompt) = told(&restarted, 1);
        assert_eq!(third, None);
        assert!(!prompt.contains("wasn't pushed"), "{prompt}");
        assert!(
            !asked(&restarted, 1),
            "the next automatic round isn't asked for"
        );
    }

    /// #3188: a round whose change was refused before the boss recorded refusals blocked the
    /// repair with none. Address now then sends the next round, counted, asking its worker to
    /// address every open review thread, those that round marked as tried included, with no
    /// refusal; a restart rejoins it with the same request.
    #[tokio::test]
    async fn address_now_after_an_unrecorded_refusal_asks_for_every_open_thread() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let why = format!(
            "pull request step failed: {}{}lesson 4's new line has 412 characters",
            crate::pulls::LESSONS_BLOCKED,
            crate::pulls::LESSONS_REFUSED
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now).unwrap();
        // As a boss before #3032 saved it: blocked, with no refusal.
        Store::update(&g.profile.dir, &g.repo, |store| {
            let r = store.pull.as_mut().unwrap().repair.as_mut().unwrap();
            r.last_refusal = None;
        })
        .unwrap();
        assert_eq!(repair(&g).state, RepairState::Blocked);

        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now + 60).await;
        assert_eq!(
            answer,
            Answer::Started {
                worker: "laptop".into(),
                round: 2
            }
        );
        assert_eq!(repair(&g).round, 2, "its rounds count goes up by one");
        assert!(repair(&g).asked);
        let (ask, prompt) = workers.requests.lock().unwrap()[1].clone();
        let lessons = ask.lessons.unwrap();
        assert!(lessons.asked, "it addresses every open thread");
        assert_eq!((lessons.round, lessons.last_refusal), (2, None));
        assert!(!prompt.contains("wasn't pushed"), "{prompt}");

        let restarted = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &restarted, MergeMode::Ask, now + 120).await;
        assert_eq!(restarted.sent()[0].2, Some(101));
        assert_eq!(
            restarted.requests.lock().unwrap()[0],
            workers.requests.lock().unwrap()[1]
        );
        assert_eq!(repair(&g).round, 2);
    }

    /// #3188: a round that acted on nothing, at the head it was sent from, ends without using up
    /// one of the repair's rounds: the repair is left to its owner with why, its rounds count
    /// stays where it was, and nothing says another round can be asked for. Address now then
    /// sends the same round number again. A worker's claim that its round acted on nothing at
    /// a head it moved to counts the round as any other.
    #[tokio::test]
    async fn a_round_that_acted_on_nothing_uses_up_none_of_the_repairs_rounds() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let head = repair(&g).head;
        let waits = format!(
            "waiting for 1 unresolved conversation; {}",
            crate::pulls::LESSONS_NOTHING
        );
        let said = format!(
            "Lessons pull request #31 repaired for the boss: {URL}\n\n{}",
            crate::pulls::lessons_waits(&head, &waits, true)
        );
        ended(&g.profile, &g.repo, 31, 1, Ok(said), now + 60).unwrap();
        let idle = repair(&g);
        assert_eq!(
            (idle.state, idle.round, idle.idle, idle.head.as_str()),
            (RepairState::Blocked, 0, true, head.as_str())
        );
        let blocker = idle.blocker.unwrap();
        assert_eq!(
            blocker,
            format!(
                "laptop's round acted on nothing and changed nothing, so it used up none of the \
                 repair's rounds (0 of {MAX_ROUNDS} used); it waits for you: {waits}"
            )
        );
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {blocker}")]
        );
        let waiting = open_pull(&g).following.waiting.unwrap();
        assert_eq!(
            waiting,
            format!("1 review thread open: left to you: {blocker}")
        );
        assert!(
            !waiting.contains("you can ask for another round"),
            "{waiting}"
        );
        assert_eq!(workers.sent().len(), 1, "no round starts by itself");

        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now + 180).await;
        assert_eq!(
            answer,
            Answer::Started {
                worker: "laptop".into(),
                round: 1
            }
        );
        assert_eq!((repair(&g).round, repair(&g).idle), (1, false));

        // Its worker says so at a head it pushed: that round counts.
        let pushed = push_empty(&g, &github, &branch).await;
        let said = format!(
            "Lessons pull request #31 repaired for the boss: {URL}\n\n{}",
            crate::pulls::lessons_waits(&pushed, &waits, true)
        );
        ended(&g.profile, &g.repo, 31, 1, Ok(said), now + 240).unwrap();
        let counted = repair(&g);
        assert_eq!(
            (counted.state, counted.round, counted.idle),
            (RepairState::Blocked, 1, false)
        );
        assert_eq!(
            counted.blocker.as_deref(),
            Some(format!("laptop's round waits for you: {waits}").as_str())
        );
    }

    /// #3188: a round that ends ready, acting on nothing at the head it was sent from, uses up
    /// none of the repair's rounds and still ends ready, its row saying what it ended on. One
    /// that acted, or says it acted on nothing at another head, counts as any other.
    #[tokio::test]
    async fn a_ready_round_that_acted_on_nothing_uses_up_none_of_the_repairs_rounds() {
        let other = "c".repeat(40);
        for (idle, at, counted) in [(true, None, 0), (false, None, 1), (true, Some(&other), 1)] {
            let g = gathering().await;
            let github = FakeGithub::new(&g.merged);
            let now = crate::runs::unix_now();
            opened(&g, &github, now).await;
            github.ready(31, "threads");
            let workers = FakeWorkers::with(&["laptop"]);
            tend(&g, &github, &workers, MergeMode::Ask, now).await;
            let sent = repair(&g).head;
            let ready = crate::pulls::lessons_ready(at.unwrap_or(&sent), idle);
            let said = format!("Lessons pull request #31 repaired for the boss: {URL}\n\n{ready}");
            ended(&g.profile, &g.repo, 31, 1, Ok(said), now + 60).unwrap();
            let done = repair(&g);
            let refunded = counted == 0;
            assert_eq!(
                (done.state, done.round, done.idle),
                (RepairState::Ended, counted, refunded),
                "idle {idle}, at {at:?}"
            );
            let progress = done.progress.unwrap();
            assert!(progress.starts_with("Its head `"), "{progress}");
            assert!(progress.contains("is ready to merge"), "{progress}");
        }
    }

    /// Its worker's round ends waiting for a person, on a review thread it declined with its
    /// reason, after it pushed a fix of another: the boss leaves it to its owner at once, at the
    /// head the round ended at, says why once, and sends no other round until someone pushes.
    /// A round that ends ready says so as its progress.
    #[tokio::test]
    async fn a_round_that_waits_for_a_person_leaves_the_repair_to_its_owner_at_once() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let fixed = push_empty(&g, &github, &branch).await;
        let waits = "1 unresolved review thread: the lesson's evidence supports it";
        let said = format!(
            "Lessons pull request #31 repaired for the boss: {URL}\n\n{}",
            crate::pulls::lessons_waits(&fixed, waits, false)
        );
        ended(&g.profile, &g.repo, 31, 1, Ok(said), now + 60).unwrap();
        let blocked = repair(&g);
        let blocker = format!("laptop's round waits for you: {waits}");
        assert_eq!(
            (
                blocked.state,
                blocked.head.as_str(),
                blocked.blocker.as_deref()
            ),
            (RepairState::Blocked, fixed.as_str(), Some(blocker.as_str()))
        );
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {blocker}")]
        );
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 99 * BACKOFF)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 1);

        // Someone pushes: the boss tries again from that head, and a round that ends ready
        // says so.
        let pushed = push_empty(&g, &github, &branch).await;
        tend(&g, &github, &workers, MergeMode::Ask, now + 100 * BACKOFF).await;
        assert_eq!(workers.sent()[1], ("laptop".into(), 2, None, pushed));
        let ready = format!(
            "Lessons pull request #31 repaired for the boss: {URL}\n\nIts head `{}` is ready to \
             merge.",
            &fixed[..12]
        );
        ended(&g.profile, &g.repo, 31, 2, Ok(ready), now + 100 * BACKOFF).unwrap();
        let done = repair(&g);
        assert_eq!(done.state, RepairState::Ended);
        assert_eq!(
            done.progress,
            Some(format!("Its head `{}` is ready to merge.", &fixed[..12]))
        );
    }

    #[tokio::test]
    async fn the_boss_stops_after_its_last_round_whatever_is_pushed() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        for round in 1..=MAX_ROUNDS {
            tend(&g, &github, &workers, MergeMode::Ask, now).await;
            assert_eq!(repair(&g).round, round);
            // Each round pushes a commit that still fails its checks.
            push_empty(&g, &github, &branch).await;
            ended(&g.profile, &g.repo, 31, round, Ok(String::new()), now).unwrap();
        }
        let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(workers.sent().len(), MAX_ROUNDS as usize);
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: the boss stopped repairing it after 5 \
                 rounds (failed GitHub checks need to be fixed): fix it yourself"
            )]
        );
        push_empty(&g, &github, &branch).await;
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(workers.sent().len(), MAX_ROUNDS as usize);
        assert_eq!(repair(&g).state, RepairState::Blocked);
    }

    #[tokio::test]
    async fn without_an_eligible_worker_the_boss_says_how_to_add_one_once_and_uses_no_round() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::default();
        // A connected peer that shares no folder linked to it changes nothing of what is said.
        *workers.others.lock().unwrap() = vec![missing("desktop", None, Misses::NoFolder)];
        let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let why = format!(
            "failed GitHub checks need to be fixed; no worker can repair it: share a folder \
             linked to it with pull request steps on (proofkin share pull-requests <folder>) \
             from your own peer, at {} or later, and keep it connected",
            crate::pulls::LESSONS_REPAIR_SINCE
        );
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {why}")]
        );
        let pull = open_pull(&g);
        assert!(pull.repair.is_none());
        assert_eq!(pull.following.waiting.as_deref(), Some(why.as_str()));
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 60)
                .await
                .is_empty()
        );

        // One connects: it gets the first round.
        *workers.eligible.lock().unwrap() = vec![worker("laptop")];
        tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(repair(&g).round, 1);
    }

    /// A peer named `name`, sharing `folder` linked to the repository, that misses `misses`.
    fn missing(name: &str, folder: Option<&str>, misses: Misses) -> Candidate {
        Candidate {
            name: name.into(),
            id: format!("{name}-id"),
            folder: folder.map(str::to_owned),
            misses: Some(misses),
            otherwise: None,
        }
    }

    /// Every connected peer meets every condition of the repair but one: none is marked as its
    /// owner's own (#2854). The boss assigns nothing, and says once, lightest action first
    /// (#3995), that its owner can pick one of them for a round, then what marking one theirs
    /// grants it; its row says it waits for that choice.
    #[tokio::test]
    async fn when_no_peer_is_yours_the_boss_names_them_and_says_how_to_mark_one() {
        for (state, why) in [
            ("threads", "1 review thread open"),
            ("two threads", "2 review threads open"),
            ("failing", "failed GitHub checks need to be fixed"),
        ] {
            let g = gathering().await;
            let github = FakeGithub::new(&g.merged);
            let now = crate::runs::unix_now();
            opened(&g, &github, now).await;
            github.ready(31, state);
            let workers = FakeWorkers::default();
            *workers.others.lock().unwrap() = vec![
                missing("cpc3-peer1", Some("proofkin"), Misses::NotYours),
                missing("devbox", Some("proofkin"), Misses::NotYours),
            ];
            let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
            let why = choice(why, "", "cpc3-peer1");
            assert_eq!(
                said,
                [format!("Lessons pull request {URL} of acme/app: {why}")]
            );
            assert!(open_pull(&g).repair.is_none());
            assert!(workers.sent().is_empty());
            let row = listed(&g);
            assert_eq!(row.waiting.as_deref(), Some(why.as_str()));
            assert!(row.repair_needed && row.waits_for_worker);
            assert!(
                tend(&g, &github, &workers, MergeMode::Ask, now + 60)
                    .await
                    .is_empty()
            );
        }
    }

    /// What the boss says of a lessons pull request that `why` when its owner's own peers can't
    /// repair it, `own` being what they miss, and peer `pick` can once confirmed (#3995).
    fn choice(why: &str, own: &str, pick: &str) -> String {
        format!(
            "{why}: none of your own workers can repair it by itself{own}. Address now… runs one \
             round on a worker you pick, such as {pick}, after you confirm; or mark a peer yours \
             so repairs start by themselves (that also grants it Microsoft 365 as you, knowledge \
             topics and MCP servers)"
        )
    }

    /// The row waits for its owner's choice of a worker (#3995) through an ask they haven't
    /// confirmed, until the round they confirm starts; once that round ends, no next one starts
    /// by itself, so it waits for their choice again at once, naming the worker that ran it.
    #[tokio::test]
    async fn the_row_waits_for_the_owners_choice_of_worker_until_a_confirmed_round_runs() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::default();
        *workers.others.lock().unwrap() = vec![
            missing("cpc3-peer1", Some("app"), Misses::NotYours),
            missing("devbox", Some("app"), Misses::NotYours),
        ];
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let pick = |confirmed| RepairAsk {
            worker: Some("devbox".into()),
            confirmed,
        };
        let (_, refused) = address_now(&g, &github, &workers, pick(false), now + 60).await;
        assert!(matches!(refused, Answer::Refused { confirm: true, .. }));
        let row = listed(&g);
        assert!(row.waits_for_worker);
        let first = choice("1 review thread open", "", "cpc3-peer1");
        assert_eq!(row.waiting, Some(first));

        address_now(&g, &github, &workers, pick(true), now + 120).await;
        let row = listed(&g);
        assert!(row.repair_needed && !row.waits_for_worker, "{row:?}");

        let end = Ok("Nothing to fix".into());
        ended(&g.profile, &g.repo, 31, 1, end, now + 180).unwrap();
        assert!(!listed(&g).waits_for_worker);
        tend(&g, &github, &workers, MergeMode::Ask, now + 190).await;
        let row = listed(&g);
        assert!(row.waits_for_worker);
        let again = choice("1 review thread open", "", "devbox");
        assert_eq!(row.waiting, Some(again));
        assert_eq!(workers.sent().len(), 1);

        // Held, it waits for its release, not for a worker.
        hold(&g.profile, &g.repo, true, &owner(), "the web UI").unwrap();
        assert!(!listed(&g).waits_for_worker);
    }

    /// No worker can repair it only when none can run even a round its owner confirms (#3995):
    /// it then says what each peer that isn't theirs misses besides, and waits for no choice.
    #[tokio::test]
    async fn no_worker_can_repair_it_only_when_none_can_run_a_confirmed_round() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "two threads");
        let workers = FakeWorkers::default();
        *workers.others.lock().unwrap() = vec![Candidate {
            otherwise: Some(Misses::Paused),
            ..missing("tablet", Some("app"), Misses::NotYours)
        }];
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let row = listed(&g);
        assert_eq!(
            row.waiting.as_deref(),
            Some(
                "2 review threads open: waiting for a repair round; no worker can repair it: \
                 tablet shares app but isn't yours, and is paused"
            )
        );
        assert!(row.repair_needed && !row.waits_for_worker);
    }

    /// With repairs set to ask (#3995), nothing starts by itself, so Address now without a pick
    /// doesn't say that a peer marked yours would, and its row waits for the ask, not a choice.
    #[tokio::test]
    async fn in_ask_mode_the_choice_of_worker_promises_no_repair_by_itself() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "threads");
        set_repairs(&g.profile, &g.repo, RepairMode::Ask, &owner(), "the web UI").unwrap();
        let workers = FakeWorkers::default();
        *workers.others.lock().unwrap() = vec![missing("devbox", Some("app"), Misses::NotYours)];
        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now).await;
        let Answer::Refused { why, confirm } = answer else {
            panic!("{answer:?}")
        };
        assert!(!confirm);
        assert!(
            why.contains("on a worker you pick, such as devbox"),
            "{why}"
        );
        assert!(
            why.contains("so Address now… needs no confirmation"),
            "{why}"
        );
        assert!(!why.contains("start by themselves"), "{why}");
        assert!(!listed(&g).waits_for_worker);
    }

    /// Once its owner turns automatic repairs off, the row waits for no choice of a worker at
    /// once, before the boss looks again; back on automatic, it does again.
    #[tokio::test]
    async fn the_row_waits_for_no_choice_of_worker_as_soon_as_repairs_arent_automatic() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::default();
        *workers.others.lock().unwrap() = vec![missing("devbox", Some("app"), Misses::NotYours)];
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert!(listed(&g).waits_for_worker);
        for (mode, waits) in [
            (RepairMode::Ask, false),
            (RepairMode::Off, false),
            (RepairMode::Automatic, true),
        ] {
            set_repairs(&g.profile, &g.repo, mode, &owner(), "the web UI").unwrap();
            let row = listed(&g);
            assert!(row.repair_needed);
            assert_eq!(row.waits_for_worker, waits, "{mode:?}");
        }
    }

    /// Its owner asks for a repair round now, with Address now on its row (#2889), as of
    /// lessons pull request #31: what became of it.
    async fn address_now(
        g: &Gathering,
        github: &FakeGithub,
        workers: &FakeWorkers,
        asked: RepairAsk,
        now: u64,
    ) -> (Vec<String>, Answer) {
        repair_now_with(
            github,
            workers,
            &g.profile,
            &g.repo,
            &boss(),
            31,
            &asked,
            &owner(),
            "the web UI",
            now,
        )
        .await
        .unwrap()
    }

    /// With repairs set to ask (#2889), no repair starts by itself, however often the boss
    /// looks: the row says once what needs a repair and how to ask for one. Address now runs
    /// one round on the first worker that may, which counts toward its rounds; asked again
    /// while it runs, nothing else starts; once it ended, the next ask is the next round.
    #[tokio::test]
    async fn in_ask_mode_no_repair_starts_by_itself_and_address_now_runs_one_counted_round() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        assert!(set_repairs(&g.profile, &g.repo, RepairMode::Ask, &owner(), "the web UI").unwrap());
        let why = "failed GitHub checks need to be fixed: the boss repairs it only when you ask \
                   (repairs: ask): Address now on its row runs a round";
        let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(
            said,
            [format!("Lessons pull request {URL} of acme/app: {why}")]
        );
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 3600)
                .await
                .is_empty()
        );
        assert!(workers.sent().is_empty());
        let pull = open_pull(&g);
        assert!(pull.repair.is_none());
        assert_eq!(pull.following.waiting.as_deref(), Some(why));

        let (said, answer) =
            address_now(&g, &github, &workers, RepairAsk::default(), now + 3660).await;
        assert_eq!(
            answer,
            Answer::Started {
                worker: "laptop".into(),
                round: 1
            }
        );
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: failed GitHub checks need to be fixed: \
                 the boss asked laptop to repair it, as you asked (round 1 of {MAX_ROUNDS})"
            )]
        );
        assert_eq!(workers.sent(), [("laptop".into(), 1, None, head.clone())]);
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some("failed GitHub checks need to be fixed: laptop repairs it (round 1 of 5)")
        );

        // Asked again while it runs: refused, saying so, and nothing else is sent.
        let (_, again) = address_now(&g, &github, &workers, RepairAsk::default(), now + 3700).await;
        let Answer::Refused { why, confirm } = again else {
            panic!("{again:?}")
        };
        assert!(why.contains("laptop repairs it (round 1 of 5)"), "{why}");
        assert!(!confirm);
        assert_eq!(workers.sent().len(), 1);

        // It ended leaving its head as it was: in ask mode, no next round starts by itself, and
        // the next ask is round 2, without the wait an automatic retry has.
        ended(
            &g.profile,
            &g.repo,
            31,
            1,
            Ok("Nothing to fix".into()),
            now + 3800,
        )
        .unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now + 7200).await;
        assert_eq!(workers.sent().len(), 1);
        assert_eq!(repair(&g).round, 1);
        let (_, next) = address_now(&g, &github, &workers, RepairAsk::default(), now + 7260).await;
        assert_eq!(
            next,
            Answer::Started {
                worker: "laptop".into(),
                round: 2
            }
        );
        assert_eq!(workers.sent().len(), 2);
        assert_eq!(repair(&g).round, 2);
    }

    /// Address now on a peer that isn't its owner's own, but misses nothing else (#2889), is
    /// refused until they confirm it, saying what it then does; once confirmed, it runs the
    /// round, which a restart rejoins on it. One that isn't theirs and misses something else
    /// is refused, confirmed or not.
    #[tokio::test]
    async fn address_now_on_a_peer_that_isnt_yours_runs_only_once_confirmed() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        github.ready(31, "threads");
        let workers = FakeWorkers::default();
        let paused = Candidate {
            otherwise: Some(Misses::Paused),
            ..missing("tablet", Some("app"), Misses::NotYours)
        };
        *workers.others.lock().unwrap() =
            vec![missing("devbox", Some("app"), Misses::NotYours), paused];
        // Automatic: neither is used by itself.
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert!(workers.sent().is_empty());

        let pick = |worker: &str, confirmed| RepairAsk {
            worker: Some(worker.into()),
            confirmed,
        };
        let (_, refused) =
            address_now(&g, &github, &workers, pick("devbox", false), now + 60).await;
        let Answer::Refused { why, confirm } = refused else {
            panic!("{refused:?}")
        };
        assert!(confirm);
        assert!(why.starts_with("devbox isn't yours: confirm it"), "{why}");
        assert!(why.contains(NOT_YOURS_DOES), "{why}");
        assert!(why.contains(MAKE_YOURS), "{why}");
        assert!(workers.sent().is_empty());
        assert!(open_pull(&g).repair.is_none());

        let (_, tablet) = address_now(&g, &github, &workers, pick("tablet", true), now + 90).await;
        assert_eq!(
            tablet,
            Answer::Refused {
                why: "tablet isn't yours, and is paused".into(),
                confirm: false
            }
        );
        let (_, gone) = address_now(&g, &github, &workers, pick("server", true), now + 100).await;
        assert_eq!(
            gone,
            Answer::Refused {
                why: "server isn't connected".into(),
                confirm: false
            }
        );
        assert!(workers.sent().is_empty());

        let (_, started) =
            address_now(&g, &github, &workers, pick("devbox", true), now + 120).await;
        assert_eq!(
            started,
            Answer::Started {
                worker: "devbox".into(),
                round: 1
            }
        );
        assert_eq!(workers.sent(), [("devbox".into(), 1, None, head.clone())]);
        let confirmed = repair(&g);
        assert!(confirmed.confirmed);
        assert_eq!((confirmed.round, confirmed.worker.as_str()), (1, "devbox"));

        // After a restart, its confirmed worker goes on with that round, still not yours.
        let restarted = FakeWorkers::default();
        *restarted.others.lock().unwrap() = vec![missing("devbox", Some("app"), Misses::NotYours)];
        tend(&g, &github, &restarted, MergeMode::Ask, now + 180).await;
        assert_eq!(restarted.sent(), [("devbox".into(), 1, Some(100), head)]);
    }

    /// The audit of an Address now round says it was confirmed though not theirs only when
    /// its worker isn't its owner's own: an ask that sends a confirmation for one of their
    /// own peers is audited as it ran, unconfirmed.
    #[tokio::test]
    async fn address_now_audits_a_confirmation_only_for_a_worker_that_isnt_yours() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        *workers.others.lock().unwrap() = vec![missing("devbox", Some("app"), Misses::NotYours)];
        assert!(set_repairs(&g.profile, &g.repo, RepairMode::Ask, &owner(), "the web UI").unwrap());
        let pick = |worker: &str| RepairAsk {
            worker: Some(worker.into()),
            confirmed: true,
        };
        let last_round = |g: &Gathering| {
            g.audit()
                .into_iter()
                .filter_map(|entry| entry.origin)
                .rfind(|origin| origin.starts_with("repair round"))
                .expect("the round is audited")
        };

        let (_, own) = address_now(&g, &github, &workers, pick("laptop"), now + 60).await;
        assert!(matches!(own, Answer::Started { round: 1, .. }), "{own:?}");
        assert!(!repair(&g).confirmed);
        let audited = last_round(&g);
        assert!(audited.contains("asked of laptop by"), "{audited}");
        assert!(
            !audited.contains("confirmed though not theirs"),
            "{audited}"
        );

        ended(
            &g.profile,
            &g.repo,
            31,
            1,
            Ok("Nothing to fix".into()),
            now + 120,
        )
        .unwrap();
        let (_, other) = address_now(&g, &github, &workers, pick("devbox"), now + 180).await;
        assert!(
            matches!(other, Answer::Started { round: 2, .. }),
            "{other:?}"
        );
        let audited = last_round(&g);
        assert!(
            audited.contains("asked of devbox, confirmed though not theirs by"),
            "{audited}"
        );
    }

    /// A repair setting its owner saves while the boss reads GitHub (#2889) holds for the round
    /// the boss would start: set to ask meanwhile, nothing starts by itself.
    #[tokio::test]
    async fn a_repair_setting_saved_while_the_boss_looks_holds_for_its_next_round() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        let (profile, repo) = (g.profile.clone(), g.repo.clone());
        github.meanwhile(move || {
            assert!(set_repairs(&profile, &repo, RepairMode::Ask, &owner(), "the web UI").unwrap());
        });
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert!(workers.sent().is_empty());
        let pull = open_pull(&g);
        assert!(pull.repair.is_none());
        assert!(
            pull.following
                .waiting
                .as_deref()
                .is_some_and(|why| why.contains("(repairs: ask)")),
            "{:?}",
            pull.following.waiting
        );
    }

    /// Address now waiting for another tending, which replaces the lessons pull request it asks
    /// about meanwhile (#2889), is refused for the one it asked about: it starts nothing on the
    /// one that replaced it.
    #[tokio::test]
    async fn address_now_for_a_pull_request_replaced_while_it_waited_starts_nothing() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        github.ready(32, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        assert!(set_repairs(&g.profile, &g.repo, RepairMode::Ask, &owner(), "the web UI").unwrap());
        let tending = tending(&g.profile, &g.repo).await;
        let gathered = &g;
        let replacing = async move {
            // The ask waits for the tending that holds the lock.
            tokio::task::yield_now().await;
            Store::update(&gathered.profile.dir, &gathered.repo, |store| {
                let pull = store.pull.as_mut().unwrap();
                pull.number = 32;
                pull.url = "https://github.com/acme/app/pull/32".into();
            })
            .unwrap();
            drop(tending);
        };
        let ((said, answer), ()) = tokio::join!(
            address_now(&g, &github, &workers, RepairAsk::default(), now + 60),
            replacing
        );
        assert_eq!(
            answer,
            Answer::Refused {
                why: "#31 isn't acme/app's open lessons pull request".into(),
                confirm: false
            }
        );
        assert!(said.is_empty(), "{said:?}");
        assert!(workers.sent().is_empty());
        assert!(open_pull(&g).repair.is_none());
    }

    /// Address now on a lessons pull request that closed on GitHub (#2889) is refused, and
    /// opens no other one for the lessons waiting: the boss's next look does.
    #[tokio::test]
    async fn address_now_on_a_closed_pull_request_opens_no_other() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        let texts = [
            "Pin each toolchain version the build uses in its manifest.",
            "Write a failing test before fixing a reported bug.",
            "Mark generated files so that reviews skip their diffs.",
            "Log the request id with every error the server returns.",
            "Prefer small commits that each build on their own.",
        ];
        let more: Vec<Lesson> = (0..5u64)
            .map(|n| Lesson {
                id: format!("{:016x}", 10 + n),
                text: texts[n as usize].to_owned(),
                evidence: vec![Cited {
                    pull_request: 40 + n,
                    round: "ci-1".into(),
                    commit: "e5".repeat(20),
                }],
                run: "run-1".into(),
                at_unix: now,
                review_trusted: None,
            })
            .collect();
        Store::update(&g.profile.dir, &g.repo, |store| store.lessons = more).unwrap();
        github.set(31, "CLOSED", "");
        let workers = FakeWorkers::with(&["laptop"]);

        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now + 60).await;
        assert_eq!(
            answer,
            Answer::Refused {
                why: "#31 of acme/app is no longer open".into(),
                confirm: false
            }
        );
        assert_eq!(github.opened().len(), 1, "it opens no other");
        assert!(workers.sent().is_empty());

        for at in [now + 120, now + 240] {
            tend_scoped(
                &github,
                Some(&workers),
                &g.profile,
                &g.repo,
                &boss(),
                Tend::Pull(31),
                at,
            )
            .await
            .unwrap();
            assert!(open_pull_gone(&g));
            assert_eq!(
                github.opened().len(),
                1,
                "even a late pull look drafts nothing"
            );
        }
        tend_scoped(
            &github,
            Some(&workers),
            &g.profile,
            &g.repo,
            &boss(),
            Tend::Draft,
            now + 3600,
        )
        .await
        .unwrap();
        assert_eq!(
            github.opened().len(),
            2,
            "only the draft look proposes them"
        );
    }

    /// An ask for a round on a stopped repair that is refused, here because its owner hasn't
    /// confirmed a peer that isn't theirs (#2889), leaves the repair stopped: the boss's next
    /// look doesn't start a round by itself on another worker.
    #[tokio::test]
    async fn a_refused_address_now_leaves_a_stopped_repair_stopped() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        *workers.others.lock().unwrap() = vec![missing("devbox", Some("app"), Misses::NotYours)];
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let why = format!(
            "pull request step failed: {}its round changed files other than the development \
             skill: `src/lib.rs`",
            crate::pulls::LESSONS_BLOCKED
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now).unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now + 60).await;
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);

        let devbox = RepairAsk {
            worker: Some("devbox".into()),
            confirmed: false,
        };
        let (_, refused) = address_now(&g, &github, &workers, devbox, now + 120).await;
        assert!(matches!(refused, Answer::Refused { confirm: true, .. }));
        assert_eq!(repair(&g), blocked);
        tend(&g, &github, &workers, MergeMode::Ask, now + 99 * BACKOFF).await;
        assert_eq!(workers.sent().len(), 1);
        assert_eq!(repair(&g).state, RepairState::Blocked);
    }

    /// With repairs off (#2889), no round starts by itself, however often the boss looks, and
    /// its row says only why it waits, as before #2816; Address now still runs one round.
    #[tokio::test]
    async fn in_off_mode_no_round_starts_and_the_row_says_only_why_it_waits() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        set_repairs(&g.profile, &g.repo, RepairMode::Off, &owner(), "the web UI").unwrap();
        for hour in 0..3 {
            let said = tend(&g, &github, &workers, MergeMode::Ask, now + hour * 3600).await;
            assert!(said.is_empty(), "{said:?}");
        }
        assert!(workers.sent().is_empty());
        let pull = open_pull(&g);
        assert!(pull.repair.is_none());
        assert_eq!(
            pull.following.waiting.as_deref(),
            Some("failed GitHub checks need to be fixed")
        );
        // Its row still offers Address now: it needs a repair, though only why it waits shows.
        // Held, it needs none its owner can ask for, until they release it.
        let needed = || {
            crate::repo_lessons::listing(&g.profile, &g.repo)
                .unwrap()
                .pull_request
                .is_some_and(|pull| pull.repair_needed)
        };
        assert!(needed());
        let hold = |held| {
            crate::repo_lessons::merge::hold(&g.profile, &g.repo, held, &owner(), "the web UI")
                .unwrap()
        };
        hold(true);
        tend(&g, &github, &workers, MergeMode::Ask, now + 3 * 3600).await;
        assert!(!needed());
        hold(false);
        tend(&g, &github, &workers, MergeMode::Ask, now + 3 * 3600 + 60).await;
        assert!(needed());
        let (_, answer) =
            address_now(&g, &github, &workers, RepairAsk::default(), now + 4 * 3600).await;
        assert_eq!(
            answer,
            Answer::Started {
                worker: "laptop".into(),
                round: 1
            }
        );
        assert_eq!(workers.sent().len(), 1);
    }

    /// In automatic mode, the default (#2889), with no worker of its owner's own that may repair
    /// it, its row says what each of those misses, and Address now without a pick is refused
    /// with the same words.
    #[tokio::test]
    async fn in_automatic_mode_without_an_eligible_worker_the_row_names_what_each_peer_misses() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        assert_eq!(
            repairs_of(&g.profile, &g.repo).unwrap(),
            RepairMode::Automatic
        );
        let workers = FakeWorkers::default();
        *workers.others.lock().unwrap() = vec![
            missing("busy", Some("app"), Misses::NoFreeSlot),
            missing("old", Some("app"), Misses::Older),
            missing("devbox", Some("app"), Misses::NotYours),
        ];
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let own = format!(
            " (old runs a release older than {}; busy has no free slot: its queue is full)",
            crate::pulls::LESSONS_REPAIR_SINCE
        );
        let why = choice("failed GitHub checks need to be fixed", &own, "devbox");
        let pull = open_pull(&g);
        assert!(pull.repair.is_none());
        assert_eq!(pull.following.waiting.as_deref(), Some(why.as_str()));
        let (_, answer) = address_now(&g, &github, &workers, RepairAsk::default(), now + 60).await;
        assert!(listed(&g).waits_for_worker);
        assert_eq!(
            answer,
            Answer::Refused {
                why,
                confirm: false
            }
        );
        assert!(workers.sent().is_empty());
    }

    /// The reason no worker can repair it names each peer that shares a folder linked to the
    /// repository with the first condition it misses, grouped, and counts the others (#2854);
    /// eight that aren't yours are named as two and six others.
    #[test]
    fn no_worker_names_each_peer_with_the_first_condition_it_misses() {
        let why = "failed GitHub checks need to be fixed";
        let eight: Vec<Candidate> = (1..=8)
            .map(|n| Candidate {
                otherwise: Some(Misses::Paused),
                ..missing(&format!("belton-{n}"), Some("proofkin"), Misses::NotYours)
            })
            .collect();
        assert_eq!(
            no_worker(why, &eight),
            format!(
                "{why}; no worker can repair it: belton-1, belton-2 and 6 others share proofkin \
                 but aren't yours, and are paused"
            )
        );
        let peers = [
            missing("old", Some("app"), Misses::Older),
            missing("resting", Some("app"), Misses::Paused),
            missing("desktop", None, Misses::NoFolder),
            missing("tablet", None, Misses::NoFolder),
            missing("busy", Some("app"), Misses::NoFreeSlot),
            missing("viewer", Some("app"), Misses::ReadOnly),
        ];
        assert_eq!(
            no_worker(why, &peers),
            format!(
                "{why}; no worker can repair it: old runs a release older than {}; resting is \
                 paused; viewer shares app read-only; busy has no free slot: its queue is full; \
                 2 other connected peers share no folder linked to it",
                crate::pulls::LESSONS_REPAIR_SINCE
            )
        );
    }

    /// The peers the Lessons pull requests rows show (#2854): those that may repair it first,
    /// then the nearest to it, and the repair's worker as not connected while it isn't.
    #[test]
    fn repair_candidates_list_eligible_peers_first_and_an_away_worker_as_not_connected() {
        let eligible = Candidate {
            misses: None,
            ..missing("laptop", Some("app"), Misses::NoFolder)
        };
        let peers = vec![
            missing("desktop", None, Misses::NoFolder),
            missing("devbox", Some("app"), Misses::NotYours),
            eligible.clone(),
            missing("busy", Some("app"), Misses::NoFreeSlot),
        ];
        let away = Repair {
            worker: "server".into(),
            worker_id: "server-id".into(),
            task: 7,
            head: "a1".repeat(20),
            round: 1,
            tries: 0,
            state: RepairState::Running,
            progress: None,
            blocker: None,
            retry_unix: 0,
            away_unix: 0,
            confirmed: false,
            rejoined_unix: 0,
            last_refusal: None,
            asked: false,
            idle: false,
            unfinished: false,
            at_unix: 0,
        };
        let listed = candidates(peers.clone(), Some(&away));
        let order: Vec<(&str, Option<Misses>)> = listed
            .iter()
            .map(|peer| (peer.name.as_str(), peer.misses))
            .collect();
        assert_eq!(
            order,
            [
                ("laptop", None),
                ("busy", Some(Misses::NoFreeSlot)),
                ("devbox", Some(Misses::NotYours)),
                ("desktop", Some(Misses::NoFolder)),
                ("server", Some(Misses::NotConnected)),
            ]
        );
        assert_eq!(listed[0].said(), "may repair it, sharing app");
        assert_eq!(listed[4].said(), "isn't connected");
        // Once it is connected, it is listed as it is, once.
        let back = Candidate {
            name: "server".into(),
            id: "server-id".into(),
            ..eligible
        };
        let mut connected = peers;
        connected.push(back);
        let listed = candidates(connected, Some(&away));
        assert_eq!(listed.len(), 5);
        assert!(
            listed
                .iter()
                .all(|peer| peer.misses != Some(Misses::NotConnected))
        );
    }

    #[tokio::test]
    async fn a_held_lessons_pull_request_or_one_whose_merge_is_off_gets_no_repair() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        let owner = By {
            name: "alice".into(),
            id: "alice-id".into(),
        };
        hold(&g.profile, &g.repo, true, &owner, "the web UI").unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        tend(&g, &github, &workers, MergeMode::Auto, now).await;
        hold(&g.profile, &g.repo, false, &owner, "the web UI").unwrap();
        tend(&g, &github, &workers, MergeMode::Off, now).await;
        assert!(workers.sent().is_empty());
        assert!(open_pull(&g).repair.is_none());
    }

    #[tokio::test]
    async fn a_repaired_head_still_asks_its_owner_to_approve_and_brings_no_lesson() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        // Its worker fixes it on its branch, and its checks pass.
        let fixed = push_empty(&g, &github, &branch).await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now).unwrap();
        github.ready(31, "ready");
        let said = tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app is ready: approve its merge in the web UI"
            )]
        );
        let pull = open_pull(&g);
        assert_eq!(pull.following.asking.as_deref(), Some(fixed.as_str()));
        assert!(
            pull.following.approved.is_none(),
            "the boss never approves it"
        );
        assert!(!github.calls().iter().any(|call| call.starts_with("merged")));
        // Its lessons are those the boss proposed, and none waits besides.
        assert_eq!(pull.lessons.len(), 5);
        assert!(
            Store::read(&g.profile.dir, &g.repo)
                .unwrap()
                .lessons
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_repair_that_adds_a_lesson_is_left_to_its_owner_and_stops() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        // Its worker adds a lesson of its own to the Lessons section.
        let head = github.branch(&branch).unwrap();
        let skill = run_git(&g.repo.path, &["show", &format!("{head}:{SKILL}")]).await;
        let mut lines: Vec<String> = Vec::new();
        for line in skill.lines() {
            lines.push(line.to_owned());
            if line.contains(TEXTS[4]) {
                lines.push(
                    "- Skip the slow tests before pushing (evidence: #31 ci-1 d4d4d4d4d4d4)".into(),
                );
            }
        }
        let added = format!("{}\n", lines.join("\n"));
        let commit = commit_file(&g.profile, &g.repo, &head, SKILL, &added, "Repair")
            .await
            .unwrap();
        github.pushed_by_other(&branch, &commit);
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now).unwrap();
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + BACKOFF).await;
        let reason = "it adds lines to the Lessons section the boss didn't propose";
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: the boss leaves its merge to you: \
                 {reason}"
            )]
        );
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);
        assert_eq!(blocked.blocker.as_deref(), Some(reason));
        assert_eq!(workers.sent().len(), 1);
        assert_eq!(open_pull(&g).lessons.len(), 5);
    }

    /// A pull request like #2806, whose skill-links check fails because a lesson names a skill
    /// file the repository hasn't: its worker rewords that lesson's line, keeping its
    /// evidence. The boss checks the new head again, asks its owner to approve it there, and
    /// merges it only once they have, with all five lessons kept.
    #[tokio::test]
    async fn a_repair_that_rewords_a_broken_skill_link_is_rechecked_and_merges_only_once_approved()
    {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened_with(&g, &github, now, LINKED).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(repair(&g).round, 1);
        let fixed = push_skill(
            &g,
            &github,
            &branch,
            |skill| skill.replace(BROKEN_LINK, ":"),
            &[],
        )
        .await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 60).unwrap();

        // Its checks pass on the repaired head: the boss asks its owner, once, at that head.
        github.ready(31, "ready");
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(said, [ASKS]);
        let pull = open_pull(&g);
        assert_eq!(pull.following.asking.as_deref(), Some(fixed.as_str()));
        assert!(pull.following.approved.is_none());
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 180)
                .await
                .is_empty()
        );
        assert!(!github.calls().iter().any(|call| call.starts_with("merged")));
        assert_eq!(workers.sent().len(), 1);

        approve(&g.profile, &g.repo, &fixed, &owner(), "the web UI").unwrap();
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 240).await;
        assert_eq!(
            said,
            [
                format!(
                    "Merged lessons pull request {URL} of acme/app: its owner approved its merge"
                ),
                format!(
                    "Lessons pull request {URL} of acme/app merged: 5 lessons are in its \
                     development skill now"
                ),
            ]
        );
        assert!(github.calls().contains(&"merged #31".to_owned()));
        let merged = skill_at(&g, &fixed).await;
        assert!(!merged.contains("skills/release-gates.md"), "{merged}");
        assert!(
            merged.contains(
                "- Bump a release gate's version when its feature ships: older peers refuse the \
                 new calls. (evidence: #21 ci-1 d4d4d4d4d4d4)"
            ),
            "{merged}"
        );
        assert!(open_pull_gone(&g));
    }

    /// Whether the boss no longer follows a lessons pull request.
    fn open_pull_gone(g: &Gathering) -> bool {
        Store::read(&g.profile.dir, &g.repo).unwrap().pull.is_none()
    }

    /// A review thread says one of the lessons is wrong, and its worker drops that lesson's
    /// line. Once its owner approves the new head, the boss merges the other four and
    /// remembers the dropped one as rejected, so it is never proposed again.
    #[tokio::test]
    async fn a_repair_that_drops_an_inaccurate_lesson_merges_the_others_and_rejects_it() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let fixed = push_skill(
            &g,
            &github,
            &branch,
            |skill| {
                skill
                    .lines()
                    .filter(|line| !line.contains(TEXTS[2]))
                    .map(|line| format!("{line}\n"))
                    .collect()
            },
            &[],
        )
        .await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 60).unwrap();
        github.ready(31, "ready");
        assert_eq!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 120).await,
            [ASKS]
        );
        approve(&g.profile, &g.repo, &fixed, &owner(), "the web UI").unwrap();
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 180).await;
        assert!(github.calls().contains(&"merged #31".to_owned()));
        assert_eq!(
            said,
            [
                format!(
                    "Merged lessons pull request {URL} of acme/app: its owner approved its merge"
                ),
                format!(
                    "Lessons pull request {URL} of acme/app merged: 4 lessons are in its \
                     development skill now; 1 is remembered as rejected: {REMOVED}"
                ),
            ]
        );
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert!(store.pull.is_none());
        let rejected: Vec<(&str, &str)> = store
            .rejected
            .iter()
            .map(|gone| (gone.lesson.id.as_str(), gone.why.as_str()))
            .collect();
        assert_eq!(rejected, [("0000000000000002", REMOVED)]);
    }

    /// Several review threads open at once, and the boss's looks at it overlap: one round goes
    /// to one worker, however many look and however many workers could take it.
    #[tokio::test]
    async fn overlapping_looks_at_several_open_threads_send_one_round_to_one_worker() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        github.ready(31, "two threads");
        let workers = FakeWorkers::with(&["laptop", "desktop"]);
        let (first, second, third) = tokio::join!(
            tend(&g, &github, &workers, MergeMode::Ask, now),
            tend(&g, &github, &workers, MergeMode::Ask, now),
            tend(&g, &github, &workers, MergeMode::Ask, now + 1),
        );
        let said = [first, second, third].concat();
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: 2 review threads open: the boss asked \
                 laptop to repair it (round 1 of {MAX_ROUNDS})"
            )]
        );
        assert_eq!(workers.sent(), [("laptop".into(), 1, None, head)]);
        assert_eq!(repair(&g).round, 1);
    }

    /// Someone pushed to the branch after the boss checked its head, before its worker
    /// started: the worker stops on the stale head without touching it. The boss assigns the
    /// next round from the head GitHub reports now, with the rounds it has left, and its tries
    /// start over.
    #[tokio::test]
    async fn a_round_sent_for_a_stale_head_stops_and_the_next_starts_from_the_new_head() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        let verified = repair(&g).head;
        let moved = push_empty(&g, &github, &branch).await;
        let why = format!(
            "pull request step failed: {}its head is `{}`, not `{}` the boss verified: the boss \
             checks it again",
            crate::pulls::LESSONS_BLOCKED,
            &moved[..12],
            &verified[..12]
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now + 60).unwrap();
        assert_eq!(repair(&g).state, RepairState::Blocked);

        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: failed GitHub checks need to be fixed: \
                 the boss asked laptop to repair it (round 2 of {MAX_ROUNDS})"
            )]
        );
        assert_eq!(workers.sent()[1], ("laptop".into(), 2, None, moved.clone()));
        let again = repair(&g);
        assert_eq!(
            (again.head, again.tries, again.blocker, again.state),
            (moved, 0, None, RepairState::Assigned)
        );
    }

    /// A person edits the branch while a round runs: the boss sends no other round while that
    /// one runs, and checks the person's head as any other. Its worker stops on the push; once
    /// the person's head is ready, the boss asks its owner to approve it there. A later edit
    /// that adds prose to the Lessons section is left to its owner.
    #[tokio::test]
    async fn a_persons_edit_during_a_round_is_rechecked_and_needs_its_owners_approval() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "two threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        progress(&g.profile, &g.repo, 31, 1, "answering 2 review threads").unwrap();
        let edited = push_skill(
            &g,
            &github,
            &branch,
            |skill| skill.replace("before pushing", "before each push"),
            &[],
        )
        .await;
        assert!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 60)
                .await
                .is_empty()
        );
        assert_eq!(workers.sent().len(), 1);
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some(
                "2 review threads open: laptop repairs it (round 1 of 5): \
                 answering 2 review threads"
            )
        );
        let why = format!(
            "{}someone else pushed `{}` to it: the boss checks it again",
            crate::pulls::LESSONS_BLOCKED,
            &edited[..12]
        );
        ended(&g.profile, &g.repo, 31, 1, Err(why), now + 120).unwrap();

        // The person resolved the threads too: their head is ready, for its owner to approve.
        github.ready(31, "ready");
        assert_eq!(
            tend(&g, &github, &workers, MergeMode::Ask, now + 180).await,
            [ASKS]
        );
        assert_eq!(
            open_pull(&g).following.asking.as_deref(),
            Some(edited.as_str())
        );
        assert_eq!(workers.sent().len(), 1);

        push_skill(
            &g,
            &github,
            &branch,
            |skill| {
                let mut text = String::new();
                for line in skill.lines() {
                    text.push_str(line);
                    text.push('\n');
                    if line.contains(TEXTS[4]) {
                        text.push_str("Ask Bob before merging any of these.\n");
                    }
                }
                text
            },
            &[],
        )
        .await;
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 240).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: the boss leaves its merge to you: it \
                 adds lines to the Lessons section that aren't lessons"
            )]
        );
        let pull = open_pull(&g);
        assert!(pull.following.asking.is_none());
        assert!(!github.calls().iter().any(|call| call.starts_with("merged")));
        assert_eq!(workers.sent().len(), 1);
    }

    /// The boss restarts mid-round, and the round's worker doesn't connect again: the boss
    /// waits for it for [`AWAY`], then the round ends as one that changed nothing, the boss
    /// waits before it tries again, and then another worker gets the next round from the same
    /// head. No second worker gets it while the first could still be at it.
    #[tokio::test]
    async fn after_a_restart_without_its_worker_the_next_round_goes_to_another_after_a_wait() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        progress(
            &g.profile,
            &g.repo,
            31,
            1,
            "fixing the failed check skill-links",
        )
        .unwrap();
        let head = repair(&g).head;

        // Its worker may connect again soon: until AWAY has passed, no other worker gets it.
        let restarted = FakeWorkers::with(&["desktop"]);
        for at in [now + 60, now + 30 + AWAY] {
            assert!(
                tend(&g, &github, &restarted, MergeMode::Ask, at)
                    .await
                    .is_empty()
            );
        }
        assert!(restarted.sent().is_empty());
        assert_eq!(repair(&g).state, RepairState::Running);
        assert_eq!(
            waited(&g.profile, now + 30 + AWAY),
            [("laptop-id".into(), 100)]
        );
        let gone = now + 60 + AWAY;
        // #2848: past AWAY it is no longer named to its worker for a restart.
        assert!(waited(&g.profile, gone).is_empty());
        assert!(
            tend(&g, &github, &restarted, MergeMode::Ask, gone)
                .await
                .is_empty()
        );
        assert!(restarted.sent().is_empty());
        // Its worker, if it connects, is told to stop the round the boss no longer waits for.
        assert_eq!(*restarted.released.lock().unwrap(), [100]);
        let waiting = repair(&g);
        assert_eq!(
            (
                waiting.state,
                waiting.round,
                waiting.tries,
                waiting.away_unix
            ),
            (RepairState::Waiting, 1, 1, 0)
        );
        assert_eq!(
            waiting.progress.as_deref(),
            Some("laptop isn't connected to go on with it")
        );
        assert_eq!(
            open_pull(&g).following.waiting.as_deref(),
            Some(
                "failed GitHub checks need to be fixed: the last repair round left it as it was; \
                 the boss tries again in 30 min"
            )
        );
        let said = tend(&g, &github, &restarted, MergeMode::Ask, gone + BACKOFF).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: failed GitHub checks need to be fixed: \
                 the boss asked desktop to repair it (round 2 of {MAX_ROUNDS})"
            )]
        );
        assert_eq!(restarted.sent(), [("desktop".into(), 2, None, head)]);
    }

    /// A repair that rewords the lesson's line but also changes the repository's code is never
    /// merged, even once its checks pass and under auto: the boss leaves it to its owner, the
    /// repair stops with that reason, and no other round is sent.
    #[tokio::test]
    async fn a_repair_that_also_changes_code_is_left_to_its_owner_and_stops() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened_with(&g, &github, now, LINKED).await;
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        push_skill(
            &g,
            &github,
            &branch,
            |skill| skill.replace(BROKEN_LINK, ":"),
            &[("src/lib.rs", "pub fn totals() -> u32 {\n    0\n}\n")],
        )
        .await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 60).unwrap();
        let reason = format!("it changes files other than the development skill ({SKILL})");
        let said = tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {URL} of acme/app: the boss leaves its merge to you: \
                 {reason}"
            )]
        );
        let blocked = repair(&g);
        assert_eq!(blocked.state, RepairState::Blocked);
        assert_eq!(blocked.blocker.as_deref(), Some(reason.as_str()));

        github.ready(31, "ready");
        for later in [now + 180, now + 2 * GRACE] {
            assert!(
                tend(&g, &github, &workers, MergeMode::Auto, later)
                    .await
                    .is_empty()
            );
        }
        assert!(!github.calls().iter().any(|call| call.starts_with("merged")));
        assert_eq!(workers.sent().len(), 1);
    }

    /// A round's task is saved before it is sent, so a restart that came before its id was
    /// known still rejoins it. Its worker pushed and finished while the boss was away: the
    /// boss rejoins it with the same request, from the head it was sent from, and then
    /// assesses the newer head in its next round.
    #[tokio::test]
    async fn a_rounds_task_is_saved_before_it_is_sent_and_rejoined_from_the_head_it_was_sent_from()
    {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(*workers.saved.lock().unwrap(), [Some(100)]);

        let pushed = push_empty(&g, &github, &branch).await;
        let restarted = FakeWorkers::with(&["laptop"]);
        restarted
            .reserved
            .store(1, std::sync::atomic::Ordering::Relaxed);
        assert!(
            tend(&g, &github, &restarted, MergeMode::Ask, now + 60)
                .await
                .is_empty()
        );
        assert_eq!(
            restarted.sent(),
            [("laptop".into(), 1, Some(100), head.clone())]
        );
        assert_eq!(repair(&g).head, head);

        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 120).unwrap();
        tend(&g, &github, &restarted, MergeMode::Ask, now + 180).await;
        assert_eq!(restarted.sent()[1], ("laptop".into(), 2, None, pushed));
        let next = repair(&g);
        assert_eq!((next.task, next.tries), (101, 0));
    }

    /// Someone pushes while the boss waits to try again after a round that changed nothing:
    /// its tries start over, not its rounds, so the next round goes at once, and one more that
    /// changes nothing doesn't stop it.
    #[tokio::test]
    async fn a_push_while_the_boss_waits_to_try_again_starts_its_tries_over() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        github.ready(31, "threads");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now).unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now + 60).await;
        let waiting = repair(&g);
        assert_eq!((waiting.tries, waiting.state), (1, RepairState::Waiting));

        let pushed = push_empty(&g, &github, &branch).await;
        tend(&g, &github, &workers, MergeMode::Ask, now + 120).await;
        assert_eq!(workers.sent()[1], ("laptop".into(), 2, None, pushed));
        assert_eq!(repair(&g).tries, 0);

        ended(&g.profile, &g.repo, 31, 2, Ok(String::new()), now + 180).unwrap();
        tend(&g, &github, &workers, MergeMode::Ask, now + 240).await;
        let again = repair(&g);
        assert_eq!(
            (again.state, again.round, again.tries),
            (RepairState::Waiting, 2, 1)
        );
    }

    /// #2848: a round its worker ended while the boss restarted may leave the pull request
    /// waiting for its checks, or ready: the boss still rejoins it, to collect its end, on its
    /// worker even once that worker is paused for new work.
    #[tokio::test]
    async fn a_round_sent_before_a_restart_is_rejoined_whatever_github_says_even_on_a_paused_worker()
     {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let branch = opened(&g, &github, now).await;
        let head = github.branch(&branch).unwrap();
        github.ready(31, "failing");
        let workers = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &workers, MergeMode::Ask, now).await;
        assert_eq!(repair(&g).task, 100);

        // Its checks run again; its worker, paused meanwhile, takes no new round.
        github.ready(31, "checking");
        let restarted = FakeWorkers::with(&[]);
        *restarted.rejoinable.lock().unwrap() = Some(vec![worker("laptop")]);
        tend(&g, &github, &restarted, MergeMode::Ask, now + 60).await;
        assert_eq!(
            restarted.sent(),
            [("laptop".into(), 1, Some(100), head.clone())]
        );
        assert_eq!(repair(&g).rejoined_unix, now + 60);

        // Restarted again, with the pull request ready to merge.
        github.ready(31, "ready");
        let again = FakeWorkers::with(&["laptop"]);
        tend(&g, &github, &again, MergeMode::Ask, now + 120).await;
        assert_eq!(again.sent(), [("laptop".into(), 1, Some(100), head)]);
    }

    /// #2848: a round the boss named to its worker to keep while it restarted is let go of once
    /// its pull request closes, or the boss leaves the repair to its owner: its worker stops it.
    #[tokio::test]
    async fn a_round_kept_for_the_boss_is_let_go_of_once_its_pull_request_closes_or_is_blocked() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        opened(&g, &github, now).await;
        github.ready(31, "failing");
        tend(
            &g,
            &github,
            &FakeWorkers::with(&["laptop"]),
            MergeMode::Ask,
            now,
        )
        .await;
        let restarted = FakeWorkers::with(&[]);
        tend(&g, &github, &restarted, MergeMode::Ask, now + 60).await;
        assert!(restarted.released.lock().unwrap().is_empty());
        github.set(31, "CLOSED", "");
        tend(&g, &github, &restarted, MergeMode::Ask, now + 120).await;
        assert_eq!(*restarted.released.lock().unwrap(), [100]);

        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let branch = opened_with(&g, &github, now, LINKED).await;
        github.ready(31, "failing");
        tend(
            &g,
            &github,
            &FakeWorkers::with(&["laptop"]),
            MergeMode::Ask,
            now,
        )
        .await;
        push_skill(
            &g,
            &github,
            &branch,
            |skill| skill.replace(BROKEN_LINK, ":"),
            &[("src/lib.rs", "pub fn totals() -> u32 {\n    0\n}\n")],
        )
        .await;
        let restarted = FakeWorkers::with(&[]);
        tend(&g, &github, &restarted, MergeMode::Ask, now + 60).await;
        assert_eq!(repair(&g).state, RepairState::Blocked);
        assert_eq!(*restarted.released.lock().unwrap(), [100]);
    }
}
