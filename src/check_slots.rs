//! The user's machine-wide queue for running a share's check commands.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::future::Future;
use std::io::ErrorKind;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

use crate::evidence::{CheckCost, CheckResult};
use crate::protocol::{
    Bounds, LimitRanges, MachineInfo, MachineResources, MachineSample, OwnerLimits, ResourceLimits,
};
use crate::resources::{Gauge, Volume, Work, gib, gib_up};
use crate::worktree::NumberedWorktree;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const HISTORY_LEN: usize = 5;
const DEFAULT_QUICK_SECS: u64 = 30;
const QUICK_MEMORY_LIMIT: u64 = 1 << 30;
const QUICK_OVERRUN: Duration = Duration::from_secs(60);
pub(crate) const SLOTS_ENV: &str = "PROOFKIN_CHECK_SLOTS";
pub(crate) const QUICK_SECS_ENV: &str = "PROOFKIN_CHECK_SLOTS_QUICK_SECS";

pub(crate) struct CheckSlots {
    pub home: PathBuf,
    pub limit: NonZeroUsize,
    pub quick_secs: u64,
    /// Holds checks back while the machine is short of resources; none starts them at once.
    pub gauge: Option<Arc<Gauge>>,
}

pub(crate) struct Slot {
    pub waited: Option<Duration>,
    /// One slot's lock, or every slot's for a check that runs alone.
    _locks: Vec<Lock>,
}

/// What a check waits for before it takes a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SlotWait {
    /// A free slot, with this many checks running.
    Queue(usize),
    /// The machine's resources, saying why (see [`Gauge::hold_with`]).
    Resources(String),
}

/// Agents using the same Proofkin home share both the check queue and this load report.
pub(crate) struct Machine {
    dir: PathBuf,
    id: String,
    home: PathBuf,
    /// The agent's worktrees folder, with a folder of worktrees for each shared folder.
    worktrees: Option<PathBuf>,
    /// The model's session logs of the agent's profile, whose size its report gives too.
    session_logs: Option<PathBuf>,
    gauge: Arc<Gauge>,
    /// Holds tasks back while the machine is short of resources; none starts them at once.
    admission: Option<Arc<Gauge>>,
    /// The agent's own floors, ceiling and task budget (`proofkin agent limits`).
    limits: Mutex<ResourceLimits>,
    /// Its owner's own limits, ranges for a controlling boss, and the boss whose changes
    /// are in effect, for its report.
    owner: Mutex<Option<(ResourceLimits, LimitRanges, Option<String>)>>,
    /// The task budget from [`MACHINE_TASKS_ENV`], unless the limits set one.
    budget_env: Option<usize>,
    /// The machine's check slots, for its report.
    check_slots: Option<u32>,
    /// For an agent in WSL, its link to its Windows host (see [`crate::machine_link`]), and
    /// when it last registered there; none yet: at its next report.
    host: Option<crate::machine_link::HostLink>,
    renewed: Mutex<Option<std::time::Instant>>,
}

/// The tasks the agents on one machine run at once, all together; without it, each agent
/// runs as many as its own slots allow.
pub(crate) const MACHINE_TASKS_ENV: &str = "PROOFKIN_MACHINE_TASKS";

/// How much free space past the disk floor removing build caches aims for.
const CLEAN_MARGIN: u64 = 5 << 30;

pub(crate) struct RunningTask {
    _lock: Lock,
}

impl Machine {
    pub fn open(home: &Path) -> Result<Self> {
        let home = std::path::absolute(home).context("resolving Proofkin home for machine load")?;
        let dir = home.join("check-slots");
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = home.join("machine-id");
        let id = if let Some(id) = read_machine_id(&path)? {
            id
        } else {
            let _lock = crate::store::FileLock::acquire(&path)?;
            if let Some(id) = read_machine_id(&path)? {
                id
            } else {
                let id = Uuid::new_v4().to_string();
                crate::store::write_atomic(&path, id.as_bytes())?;
                id
            }
        };
        Ok(Self {
            dir,
            id,
            home,
            worktrees: None,
            session_logs: None,
            gauge: crate::resources::system(),
            admission: crate::resources::admission(),
            limits: Mutex::default(),
            owner: Mutex::default(),
            budget_env: machine_tasks_env(),
            check_slots: slot_limit()
                .ok()
                .and_then(|slots| u32::try_from(slots.get()).ok()),
            host: None,
            renewed: Mutex::default(),
        })
    }

    /// The machine's random ID, shared by the agents using this Proofkin home.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Reports `host`'s machine ID, that of the Windows that hosts this agent in WSL, as the
    /// machine it runs on (#2268), and renews its registration there every
    /// [`crate::machine_link::RENEW_EVERY`] as it reports.
    pub fn with_host(self, host: Option<crate::machine_link::HostLink>) -> Self {
        Self { host, ..self }
    }

    /// Registers this agent again as its Windows host's guest, when it is time to.
    fn renew_host_link(&self) {
        let Some(link) = &self.host else { return };
        let mut renewed = self.renewed.lock().unwrap_or_else(|e| e.into_inner());
        if renewed.is_some_and(|at| at.elapsed() < crate::machine_link::RENEW_EVERY) {
            return;
        }
        *renewed = Some(std::time::Instant::now());
        if let Err(error) = link.renew() {
            eprintln!(
                "could not register this agent again as its Windows host's guest, in {}: \
                 {error}",
                link.registration.display()
            );
        }
    }

    /// Reports the volumes and size of the agent's worktrees in `dir` too, and holds tasks
    /// back while one of these volumes is short of space.
    pub fn with_worktrees(self, dir: PathBuf) -> Self {
        Self {
            worktrees: Some(dir),
            ..self
        }
    }

    /// Reports the size of the model's session logs in `dir` too, beside its worktrees' (#1614).
    pub fn with_session_logs(self, dir: PathBuf) -> Self {
        Self {
            session_logs: Some(dir),
            ..self
        }
    }

    /// Reads the machine through `gauge`, and holds tasks back by it.
    #[cfg(test)]
    pub fn with_gauge(self, gauge: Arc<Gauge>) -> Self {
        Self {
            gauge: gauge.clone(),
            admission: Some(gauge),
            ..self
        }
    }

    /// The first of [`Machine::task_holds`].
    #[cfg(test)]
    pub fn hold_task(&self) -> Option<String> {
        self.task_holds().into_iter().next()
    }

    /// Every reason a task can't start now, the one it waits for first: the machine is short of
    /// memory, then of disk space, then its agents already run as many tasks as its budget
    /// allows. Empty when one can start.
    pub fn task_holds(&self) -> Vec<String> {
        let mut holds = self.resource_holds();
        holds.extend(self.budget_hold());
        holds
    }

    /// Why a task can't start now for the machine's task budget, if it can't.
    fn budget_hold(&self) -> Option<String> {
        let budget = self.budget()?;
        let running = match self.running_tasks() {
            Ok(running) => running,
            Err(error) => {
                eprintln!("could not count the tasks on this machine: {error:#}");
                return None;
            }
        };
        (running >= budget).then(|| budget_text(running, budget))
    }

    /// Why a task can't start now for the machine's memory or disk space, if it can't: either
    /// is under its floor.
    fn short_of_resources(&self) -> Option<String> {
        self.resource_holds().into_iter().next()
    }

    /// Why a task can't start now for the machine's memory and for its disk space: nothing
    /// while this agent starts work without looking at them (`PROOFKIN_RESOURCE_FLOORS=off`).
    fn resource_holds(&self) -> Vec<String> {
        let Some(gauge) = &self.admission else {
            return Vec::new();
        };
        let mut volumes = vec![self.home.clone()];
        if let Some(dir) = &self.worktrees {
            volumes.extend(crate::resources::worktree_roots(dir));
        }
        gauge.holds_with(Work::Task, &volumes, &self.limits())
    }

    /// Every reason the checks waiting in `load`, this machine's own report, can't start now
    /// (#4247): its memory, disk space or processors, unless this agent starts work without
    /// looking at them (`PROOFKIN_RESOURCE_FLOORS=off`), then its check slots, all in use. Disk
    /// space is that of the Proofkin home's volume and of those the waiting checks run on. Empty
    /// with no check waiting. `load` counts this Proofkin home's checks alone, as its slots do.
    pub fn check_holds(&self, load: &MachineInfo) -> Vec<String> {
        if load.checks_waiting == 0 {
            return Vec::new();
        }
        let mut holds = self.admission.as_ref().map_or_else(Vec::new, |gauge| {
            let mut volumes = vec![self.home.clone()];
            match self.waiting_check_dirs() {
                Ok(dirs) => volumes.extend(dirs),
                Err(error) => eprintln!("could not read where checks wait to run: {error:#}"),
            }
            gauge.holds_with(Work::Check, &volumes, &self.limits())
        });
        if load
            .check_slots
            .is_some_and(|slots| load.checks_running >= slots)
        {
            holds.push(waiting_text(load.checks_running as usize));
        }
        holds
    }

    /// The folders the waiting checks run in, the first in line's first. A check of an older
    /// release doesn't say.
    fn waiting_check_dirs(&self) -> Result<Vec<PathBuf>> {
        let _queue = lock_queue(&self.dir)?;
        let mut tickets = Vec::new();
        for entry in
            fs::read_dir(&self.dir).with_context(|| format!("listing {}", self.dir.display()))?
        {
            if let Some(number) = entry?.file_name().to_str().and_then(ticket_number) {
                tickets.push(number);
            }
        }
        tickets.sort_unstable();
        let mut dirs = Vec::new();
        for number in tickets {
            let path = ticket_path(&self.dir, number);
            let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
            if try_lock_file(file, &path, File::try_lock_shared)?.is_some() {
                continue;
            }
            let path = ticket_dir_path(&path);
            match fs::read_to_string(&path) {
                Ok(dir) => dirs.push(PathBuf::from(dir)),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
            }
        }
        Ok(dirs)
    }

    /// Why a task running here may be slowed by the machine's load (#3365): its memory or disk
    /// space is under its floor, or its agents run as many tasks as its budget allows, others
    /// besides that task among them. None when neither, or it can't tell.
    pub fn loaded(&self) -> Option<String> {
        if let Some(why) = self.short_of_resources() {
            return Some(why);
        }
        let budget = self.budget()?;
        let running = self.running_tasks().ok()?;
        (running > 1 && running >= budget).then(|| {
            format!("its agents ran {running} tasks, as many as the machine's budget allows")
        })
    }

    /// Like the check slots, these files stay in place and only a held lock counts.
    /// A task finishing, being cancelled, or losing its process releases its lock.
    /// None when the agents on this machine already run as many tasks as its budget allows.
    pub fn start_task(&self) -> Result<Option<RunningTask>> {
        let Some(budget) = self.budget() else {
            return self.take_task_lock().map(Some);
        };
        // Agents count and take task locks one at a time, so two can't both take the last.
        let _queue = lock_queue(&self.dir)?;
        if self.running_tasks()? >= budget {
            return Ok(None);
        }
        self.take_task_lock().map(Some)
    }

    fn take_task_lock(&self) -> Result<RunningTask> {
        for number in 1u64.. {
            if let Some(lock) = try_lock(&self.dir.join(format!("task-{number}.lock")))? {
                return Ok(RunningTask { _lock: lock });
            }
        }
        unreachable!("a machine cannot run u64::MAX tasks")
    }

    /// The tasks the agents using this Proofkin home run now.
    fn running_tasks(&self) -> Result<usize> {
        let mut running = 0;
        let entries =
            fs::read_dir(&self.dir).with_context(|| format!("listing {}", self.dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .is_none_or(|name| lock_number(name, "task-").is_none())
            {
                continue;
            }
            let path = entry.path();
            let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
            if try_lock_file(file, &path, File::try_lock_shared)?.is_none() {
                running += 1;
            }
        }
        Ok(running)
    }

    /// The tasks the agents on this machine may run at once, all together, if limited.
    pub fn budget(&self) -> Option<usize> {
        self.limits()
            .machine_tasks
            .and_then(|budget| usize::try_from(budget).ok())
            .or(self.budget_env)
    }

    pub fn limits(&self) -> ResourceLimits {
        *self.limits.lock().unwrap()
    }

    pub fn set_limits(&self, limits: ResourceLimits) {
        *self.limits.lock().unwrap() = limits;
    }

    /// Reports the owner's own `limits`, its `ranges` for a controlling boss, and the boss
    /// whose changes are in effect.
    pub fn set_owner(&self, limits: ResourceLimits, ranges: LimitRanges, set_by: Option<String>) {
        *self.owner.lock().unwrap() = Some((limits, ranges, set_by));
    }

    /// How far a controlling boss may set each limit, the floors' defaults from `resources`.
    pub fn bounds(
        &self,
        owner: &ResourceLimits,
        ranges: &LimitRanges,
        resources: Option<&MachineResources>,
    ) -> Bounds {
        let env = self.budget_env.and_then(|n| u32::try_from(n).ok());
        Bounds::new(owner, ranges, resources, env)
    }

    /// While free space on a volume of the agent's worktrees is under the disk floor,
    /// removes the build caches of its idle worktrees there, the least recently used first,
    /// until 5 GiB more than the floor is free. Returns what it did, for the agent's log.
    pub fn clean_caches(&self) -> Vec<String> {
        let (Some(gauge), Some(dir)) = (&self.admission, &self.worktrees) else {
            return Vec::new();
        };
        let limits = self.limits();
        let mut volumes: Vec<(Volume, PathBuf, Vec<NumberedWorktree>)> = Vec::new();
        for worktree in crate::worktree::numbered_worktrees(dir) {
            let Some(volume) = gauge.volume_now(&worktree.folder) else {
                continue;
            };
            match volumes.iter_mut().find(|(seen, _, _)| seen.id == volume.id) {
                Some((_, _, worktrees)) => worktrees.push(worktree),
                None => volumes.push((volume, worktree.folder.clone(), vec![worktree])),
            }
        }
        let mut notes = Vec::new();
        for (volume, folder, worktrees) in volumes {
            let floor = crate::resources::disk_floor(volume.total, &limits);
            if volume.total == 0 || volume.free >= floor {
                continue;
            }
            let target = floor.saturating_add(CLEAN_MARGIN);
            let free = || gauge.volume_now(&folder).map_or(0, |now| now.free);
            let removed = crate::worktree::remove_idle_caches(worktrees, || free() >= target);
            if removed.is_empty() {
                continue;
            }
            let now = free();
            notes.push(format!(
                "The disk of this agent's worktrees had {} free, under its floor of {}: removed the build caches of {} idle worktree{}, the least recently used first ({}); {} free now",
                gib(volume.free),
                gib_up(floor),
                removed.len(),
                if removed.len() == 1 { "" } else { "s" },
                removed.join(", "),
                gib(now)
            ));
        }
        notes
    }

    /// Holding the queue lock lets us inspect slot and ticket locks without racing admission.
    pub fn load(&self) -> Result<Option<MachineInfo>> {
        let Some(queue) = try_lock_queue(&self.dir)? else {
            return Ok(None);
        };
        let mut load = MachineInfo {
            id: self.id.clone(),
            tasks_running: 0,
            checks_running: 0,
            checks_waiting: 0,
            resources: None,
            task_budget: self.budget().and_then(|budget| u32::try_from(budget).ok()),
            check_slots: self.check_slots,
            limits: self.limits(),
            owner: None,
            host: self.host.as_ref().map(|link| link.id.clone()),
            guests: Vec::new(),
            moved: None,
            joined_from: None,
            budgets: Default::default(),
        };
        let entries =
            fs::read_dir(&self.dir).with_context(|| format!("listing {}", self.dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let count = if lock_number(name, "task-").is_some() {
                &mut load.tasks_running
            } else if lock_number(name, "slot-").is_some() {
                &mut load.checks_running
            } else if ticket_number(name).is_some() {
                &mut load.checks_waiting
            } else {
                continue;
            };
            let path = entry.path();
            let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
            if try_lock_file(file, &path, File::try_lock_shared)?.is_none() {
                *count += 1;
            }
        }
        drop(queue);
        // The agents in WSL that run here, and what moving work folders here freed (#2268).
        load.guests = crate::machine_link::guests(&self.home);
        self.renew_host_link();
        load.moved = crate::work_folders::antivirus::move_report(
            &self.home,
            load.task_budget,
            crate::check_history::now_ms(),
        );
        let mut resources = self.gauge.read(&self.home, self.worktrees.as_deref());
        resources.session_logs_size = self
            .session_logs
            .as_deref()
            .and_then(|dir| self.gauge.measured_size(dir));
        load.owner = self
            .owner
            .lock()
            .unwrap()
            .clone()
            .map(|(limits, ranges, set_by)| OwnerLimits {
                bounds: self.bounds(&limits, &ranges, Some(&resources)),
                limits,
                set_by,
            });
        load.resources = Some(resources);
        Ok(Some(load))
    }

    /// A fresh sample of the machine for its telemetry (issue #1112), with the tasks and
    /// checks running in its last `load`.
    pub fn sample(&self, load: Option<&MachineInfo>) -> MachineSample {
        MachineSample {
            tasks: load.map_or(0, |load| load.tasks_running),
            checks: load.map_or(0, |load| load.checks_running),
            ..self.gauge.sample_now(&self.home, self.worktrees.as_deref())
        }
    }

    /// The machine's load now, for the timing of a task's model run that holds one of its task
    /// locks (#2470): processor use over the last minute, available memory, and the other
    /// tasks its agents run. Read as admission reads it, at most every 30 seconds.
    pub fn load_now(&self) -> crate::llm::timing::LoadSample {
        let resources = self.gauge.read(&self.home, None);
        crate::llm::timing::LoadSample {
            cpu_percent: resources.cpu_percent,
            memory_available: resources.memory_available,
            other_tasks: self
                .running_tasks()
                .ok()
                .map(|running| u32::try_from(running.saturating_sub(1)).unwrap_or(u32::MAX)),
        }
    }
}

fn read_machine_id(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => machine_id(text.trim())
            .map(Some)
            .with_context(|| format!("invalid machine id in {}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

pub(crate) fn machine_id(text: &str) -> Option<String> {
    let id = Uuid::parse_str(text).ok()?;
    (id.get_version_num() == 4).then(|| id.to_string())
}

pub(crate) struct CheckHistory {
    dir: PathBuf,
    check_id: String,
    quick_limit: Duration,
}

#[derive(Deserialize, Serialize)]
struct RunDuration {
    millis: u64,
    finished: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overrun: Option<String>,
    // Older records have only wall time. Missing measurements never count as zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost: Option<CheckCost>,
}

type Durations = BTreeMap<String, Vec<RunDuration>>;

struct Ticket {
    number: u64,
    lock: Lock,
}

enum Admission {
    Granted(Vec<Lock>),
    Waiting(usize),
    /// First in line, waiting for the machine's resources.
    Held(String),
    Retry,
}

/// A locked queue, slot or ticket file. Dropping it unlocks the file before closing it: a
/// child process that another thread is starting has a copy of every open file until it runs
/// its program, and on Unix that copy would keep the lock held after ours is closed.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl CheckSlots {
    pub fn for_user() -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving Proofkin home for check slots")?;
        let limit = slot_limit()?;
        let quick_secs = match std::env::var(QUICK_SECS_ENV) {
            Ok(value) => value
                .parse()
                .with_context(|| format!("{QUICK_SECS_ENV} must be a non-negative whole number"))?,
            Err(std::env::VarError::NotPresent) => DEFAULT_QUICK_SECS,
            Err(e) => return Err(e).with_context(|| format!("reading {QUICK_SECS_ENV}")),
        };
        Ok(Self {
            home,
            limit,
            quick_secs,
            gauge: crate::resources::admission(),
        })
    }

    pub fn history(&self, name: &str, command: &str) -> CheckHistory {
        CheckHistory {
            dir: self.home.join("check-slots"),
            check_id: format!("{name}:{}", crate::evidence::sha256_hex(command.as_bytes())),
            quick_limit: Duration::from_secs(self.quick_secs),
        }
    }

    #[cfg(test)]
    pub async fn acquire(&self, on_wait: impl FnMut(SlotWait)) -> Result<Slot> {
        self.acquire_with(None, false, on_wait).await
    }

    /// Dropping this future leaves at most an unlocked ticket for the next waiter to reap.
    /// When first in line, it waits while the machine is short of memory, of free space on
    /// the volume of the Proofkin home or of `check_dir`, or of processor time. `on_wait`
    /// hears each new reason to wait. When `exclusive`, it takes every slot: the check runs
    /// alone on the machine (a performance test, #1039), once the checks running finish, and
    /// none starts until it is done.
    pub async fn acquire_with(
        &self,
        check_dir: Option<&Path>,
        exclusive: bool,
        mut on_wait: impl FnMut(SlotWait),
    ) -> Result<Slot> {
        let dir = self.home.join("check-slots");
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let requested = Instant::now();
        let mut ticket = None;
        let mut reported: Option<SlotWait> = None;
        loop {
            let should_report = !matches!(reported, Some(SlotWait::Queue(_)));
            let wait =
                match self.admit_with(&dir, &mut ticket, should_report, check_dir, exclusive)? {
                    Admission::Granted(locks) => {
                        return Ok(Slot {
                            waited: reported.is_some().then(|| requested.elapsed()),
                            _locks: locks,
                        });
                    }
                    Admission::Waiting(running) => Some(SlotWait::Queue(running)),
                    Admission::Held(why) => Some(SlotWait::Resources(why)),
                    Admission::Retry => None,
                };
            if let Some(wait) = wait
                && reported.as_ref() != Some(&wait)
            {
                on_wait(wait.clone());
                reported = Some(wait);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    #[cfg(test)]
    fn admit(
        &self,
        dir: &Path,
        ticket: &mut Option<Ticket>,
        should_report: bool,
        check_dir: Option<&Path>,
    ) -> Result<Admission> {
        self.admit_with(dir, ticket, should_report, check_dir, false)
    }

    /// An exclusive admission, first in line, takes every slot or none: it keeps its ticket
    /// while any is busy, so the checks behind it wait too.
    fn admit_with(
        &self,
        dir: &Path,
        ticket: &mut Option<Ticket>,
        should_report: bool,
        check_dir: Option<&Path>,
        exclusive: bool,
    ) -> Result<Admission> {
        // The queue and slot files stay in place: deleting a locked file could let two
        // processes lock different files by the same name. The queue lock is never held
        // across an await and orders new tickets with respect to admissions.
        let Some(_queue) = try_lock_queue(dir)? else {
            return Ok(Admission::Retry);
        };
        let mut tickets = Vec::new();
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            if let Some(number) = entry.file_name().to_str().and_then(ticket_number) {
                tickets.push(number);
            }
        }
        tickets.sort_unstable();
        let mut first = true;
        for &number in &tickets {
            if ticket.as_ref().is_some_and(|own| number == own.number) {
                break;
            }
            let path = ticket_path(dir, number);
            let Some(stale) = try_lock(&path)? else {
                first = false;
                break;
            };
            remove_ticket(&path, stale)?;
        }
        let limit = self.limit.get();
        let held = if first {
            self.gauge.as_ref().and_then(|gauge| {
                let mut volumes = vec![self.home.clone()];
                volumes.extend(check_dir.map(Path::to_path_buf));
                gauge.hold_with(Work::Check, &volumes, &crate::resources::check_limits())
            })
        } else {
            None
        };
        if first && held.is_none() {
            let mut locks = Vec::new();
            for number in 1..=limit {
                match try_lock(&slot_path(dir, number))? {
                    Some(lock) => {
                        locks.push(lock);
                        if !exclusive {
                            break;
                        }
                    }
                    None if exclusive => break,
                    None => {}
                }
            }
            if (exclusive && locks.len() == limit) || (!exclusive && !locks.is_empty()) {
                if let Some(own) = ticket.take() {
                    remove_ticket(&ticket_path(dir, own.number), own.lock)?;
                }
                return Ok(Admission::Granted(locks));
            }
        }
        if ticket.is_none() {
            let number = tickets
                .last()
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .context("no check slot ticket numbers left")?;
            let path = ticket_path(dir, number);
            let lock = try_lock(&path)?.context("a new check slot ticket is already locked")?;
            // Only the machine's report reads it: failing to write it holds no check back.
            if let Some(check_dir) = check_dir
                && let Err(error) = write_ticket_dir(&path, check_dir)
            {
                eprintln!("could not say where a waiting check runs: {error:#}");
            }
            *ticket = Some(Ticket { number, lock });
        }
        if let Some(why) = held {
            // Keep the ticket: the first in line waits for the machine, and the rest behind it.
            return Ok(Admission::Held(why));
        }
        if !should_report {
            return Ok(Admission::Retry);
        }
        let running = if first && !exclusive {
            limit
        } else {
            let mut running = 0;
            for number in 1..=limit {
                if try_lock(&slot_path(dir, number))?.is_none() {
                    running += 1;
                }
            }
            running
        };
        Ok(Admission::Waiting(running))
    }
}

impl CheckHistory {
    pub fn is_quick(&self) -> bool {
        if self.quick_limit.is_zero() {
            return false;
        }
        // Writers replace the file atomically, so a quick check need not take the queue lock.
        let durations = match read_durations(&self.dir.join("durations.json")) {
            Ok(durations) => durations,
            Err(error) => {
                eprintln!("could not read check durations: {error:#}");
                return false;
            }
        };
        let Some(runs) = durations.get(&self.check_id) else {
            return false;
        };
        if runs.len() != HISTORY_LEN || runs.iter().any(|r| !r.finished || r.overrun.is_some()) {
            return false;
        }
        // For five samples a median below the cutoff means a majority below it.
        // A busy machine can stretch wall time without raising the check's own cost.
        let under = |ms| Duration::from_millis(ms) < self.quick_limit;
        let light = |cost: &CheckCost| {
            cost.cpu_millis.is_some_and(under)
                && cost
                    .peak_memory
                    .is_some_and(|bytes| bytes < QUICK_MEMORY_LIMIT)
        };
        runs.iter().filter(|r| under(r.millis)).count() > HISTORY_LEN / 2
            || runs.iter().filter_map(|r| r.cost).filter(light).count() > HISTORY_LEN / 2
    }

    /// The median time of the check's last finished runs on this machine, in milliseconds.
    pub fn typical_millis(&self) -> Option<u64> {
        let durations = read_durations(&self.dir.join("durations.json")).ok()?;
        let mut finished: Vec<u64> = durations
            .get(&self.check_id)?
            .iter()
            .filter(|run| run.finished)
            .map(|run| run.millis)
            .collect();
        finished.sort_unstable();
        finished.get(finished.len().checked_sub(1)? / 2).copied()
    }

    pub async fn watch_quick<T>(&self, work: impl Future<Output = T>) -> (T, Option<String>) {
        let deadline = Instant::now() + QUICK_OVERRUN;
        tokio::pin!(work);
        let overrun_id = || Uuid::new_v4().to_string();
        tokio::select! {
            biased;
            result = &mut work => (result, (Instant::now() >= deadline).then(overrun_id)),
            () = tokio::time::sleep_until(deadline) => {
                // Publish a lower bound while the command is still running, even if it is
                // later cancelled. Its final timing replaces this sample, not another run's.
                let overrun = Some(overrun_id());
                let pending = RunDuration {
                    millis: QUICK_OVERRUN.as_millis() as u64,
                    finished: false,
                    overrun: overrun.clone(),
                    cost: None,
                };
                let (result, ()) = tokio::join!(work, self.record(pending));
                (result, overrun)
            }
        }
    }

    pub async fn record_result(&self, result: &CheckResult, overrun: Option<String>) {
        self.record(RunDuration {
            millis: result.millis,
            finished: result.exit_code.is_some(),
            overrun,
            cost: result.cost,
        })
        .await;
    }

    async fn record(&self, sample: RunDuration) {
        if let Err(error) = self.save(sample).await {
            eprintln!("could not record check duration: {error:#}");
        }
    }

    async fn save(&self, sample: RunDuration) -> Result<()> {
        let _queue = loop {
            if let Some(lock) = try_lock_queue(&self.dir)? {
                break lock;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        };
        let path = self.dir.join("durations.json");
        let mut durations = read_durations(&path)?;
        let runs = durations.entry(self.check_id.clone()).or_default();
        if sample.overrun.is_some() {
            runs.retain(|run| run.overrun != sample.overrun);
        }
        runs.push(sample);
        drop(runs.drain(..runs.len().saturating_sub(HISTORY_LEN)));
        crate::store::write_atomic(&path, &serde_json::to_vec(&durations)?)
    }
}

fn read_durations(path: &Path) -> Result<Durations> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(durations) => Ok(durations),
            Err(e) => {
                eprintln!(
                    "ignoring invalid check durations at {}: {e}",
                    path.display()
                );
                Ok(Durations::new())
            }
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Durations::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// How a check's progress starts saying it waits for a check slot (see [`waiting_text`]).
pub(crate) const WAITING: &str = "waiting for a check slot";

pub(crate) fn waiting_text(running: usize) -> String {
    let checks = if running == 1 { "check" } else { "checks" };
    format!("{WAITING} on this machine ({running} {checks} running)")
}

fn slot_path(dir: &Path, number: usize) -> PathBuf {
    dir.join(format!("slot-{number}.lock"))
}

fn ticket_path(dir: &Path, number: u64) -> PathBuf {
    dir.join(format!("ticket-{number}.lock"))
}

/// Where the check holding the ticket at `ticket` runs. It has a file of its own because
/// Windows lets no other process read a locked one.
fn ticket_dir_path(ticket: &Path) -> PathBuf {
    ticket.with_extension("dir")
}

fn write_ticket_dir(ticket: &Path, check_dir: &Path) -> Result<()> {
    let path = ticket_dir_path(ticket);
    // Another process reads it, with a working folder of its own.
    let dir = std::path::absolute(check_dir).context("resolving the check's folder")?;
    fs::write(&path, dir.to_string_lossy().as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

fn ticket_number(name: &str) -> Option<u64> {
    lock_number(name, "ticket-")
}

fn lock_number(name: &str, prefix: &str) -> Option<u64> {
    let number = name.strip_prefix(prefix)?.strip_suffix(".lock")?;
    if number.starts_with('0') || !number.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn try_lock_queue(dir: &Path) -> Result<Option<Lock>> {
    try_lock(&dir.join("queue.lock"))
}

/// Waits for the queue lock: others hold it only for a moment.
fn lock_queue(dir: &Path) -> Result<Lock> {
    let path = dir.join("queue.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    Ok(Lock(file))
}

/// How a task says it waits for the machine's task budget (see [`budget_text`]).
pub(crate) const MACHINE_FULL: &str = "waiting for a free slot on this machine";

/// The machine's check slots: [`SLOTS_ENV`], or a quarter of its logical processors (at
/// least one).
fn slot_limit() -> Result<NonZeroUsize> {
    match std::env::var(SLOTS_ENV) {
        Ok(value) => value
            .parse()
            .with_context(|| format!("{SLOTS_ENV} must be a positive whole number")),
        Err(std::env::VarError::NotPresent) => {
            let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
            Ok(NonZeroUsize::new(cores.get() / 4).unwrap_or(NonZeroUsize::MIN))
        }
        Err(e) => Err(e).with_context(|| format!("reading {SLOTS_ENV}")),
    }
}

/// How a task says it waits for the machine's task budget, with `running` tasks running.
pub(crate) fn budget_text(running: usize, budget: usize) -> String {
    format!("{MACHINE_FULL}: {running} of {budget} in use")
}

/// The tasks and the checks the agents using the Proofkin home `home` run now: the task locks
/// and check slots of its `check-slots` folder that are held.
pub(crate) fn running(home: &Path) -> Result<(usize, usize)> {
    let dir = home.join("check-slots");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e).with_context(|| format!("listing {}", dir.display())),
    };
    let (mut tasks, mut checks) = (0, 0);
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let count = if lock_number(name, "task-").is_some() {
            &mut tasks
        } else if lock_number(name, "slot-").is_some() {
            &mut checks
        } else {
            continue;
        };
        let path = entry.path();
        let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
        if try_lock_file(file, &path, File::try_lock_shared)?.is_none() {
            *count += 1;
        }
    }
    Ok((tasks, checks))
}

/// The task budget in [`MACHINE_TASKS_ENV`], if it holds a positive whole number.
pub(crate) fn machine_tasks_env() -> Option<usize> {
    let value = std::env::var(MACHINE_TASKS_ENV).ok()?;
    match value.trim().parse() {
        Ok(budget) if budget > 0 => Some(budget),
        _ => {
            eprintln!("ignoring {MACHINE_TASKS_ENV}={value}: it must be a positive whole number");
            None
        }
    }
}

fn try_lock(path: &Path) -> Result<Option<Lock>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    try_lock_file(file, path, File::try_lock)
}

fn try_lock_file(
    file: File,
    path: &Path,
    lock: impl FnOnce(&File) -> std::result::Result<(), TryLockError>,
) -> Result<Option<Lock>> {
    match lock(&file) {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

fn remove_ticket(path: &Path, lock: Lock) -> Result<()> {
    // The queue lock still excludes other pollers, so it is safe to close and unlink.
    drop(lock);
    let _ = fs::remove_file(ticket_dir_path(path));
    fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{CheckProgress, run_check_in};

    fn one_slot(home: &Path) -> CheckSlots {
        CheckSlots {
            home: home.to_path_buf(),
            limit: NonZeroUsize::MIN,
            quick_secs: DEFAULT_QUICK_SECS,
            gauge: None,
        }
    }

    #[test]
    fn machine_ids_are_random_and_scoped_to_the_proofkin_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("example-host.local");
        let first = Machine::open(&home).unwrap();
        let same_home = Machine::open(&home).unwrap();
        let other_home = Machine::open(&root.path().join("elsewhere")).unwrap();
        assert_eq!(first.id, same_home.id);
        assert_ne!(first.id, other_home.id);
        assert_eq!(Uuid::parse_str(&first.id).unwrap().get_version_num(), 4);
        assert!(!first.id.contains("example-host"));
        assert!(machine_id("example-host.local").is_none());
        assert!(machine_id("127.0.0.1").is_none());
        assert_eq!(
            fs::read_to_string(home.join("machine-id")).unwrap(),
            first.id
        );
    }

    #[tokio::test(start_paused = true)]
    async fn machine_load_counts_only_live_tasks_check_slots_and_waiters() {
        let home = tempfile::tempdir().unwrap();
        let a = Machine::open(home.path()).unwrap();
        let b = Machine::open(home.path()).unwrap();
        let (one, two) = (a.start_task().unwrap(), b.start_task().unwrap());
        let slots = one_slot(home.path());
        let check = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut waiting = Box::pin(slots.acquire(|wait| assert_eq!(wait, SlotWait::Queue(1))));
        let mut cancelled = Box::pin(slots.acquire(|wait| assert_eq!(wait, SlotWait::Queue(1))));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert!(futures_util::poll!(&mut cancelled).is_pending());

        let counts = || {
            let load = a.load().unwrap().unwrap();
            assert_eq!(load.id, b.id);
            (load.tasks_running, load.checks_running, load.checks_waiting)
        };
        assert_eq!(counts(), (2, 1, 2));
        drop(cancelled);
        drop(one);
        assert_eq!(counts(), (1, 1, 1), "an unlocked ticket no longer counts");
        drop(waiting);
        drop(two);
        drop(check);
        assert_eq!(counts(), (0, 0, 0));
    }

    /// Issue #4247: while checks wait, a machine says what holds them: what its agent admits
    /// checks by, on the volumes they run on too, and its check slots only when all are known to
    /// be in use.
    #[tokio::test(start_paused = true)]
    async fn a_machine_says_what_holds_its_waiting_checks() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| {
            r.cpu = 95;
            r.volumes = vec![(work.path().to_path_buf(), tenths(82), 50 * GIB)];
        });
        for _ in 0..2 {
            tokio::time::advance(Duration::from_secs(30)).await;
            gauge.read(home.path(), None);
        }
        let mut looking = Machine::open(home.path()).unwrap().with_gauge(gauge);
        // As with PROOFKIN_RESOURCE_FLOORS=off.
        let mut unlooking = Machine::open(home.path()).unwrap();
        (looking.check_slots, unlooking.check_slots) = (Some(1), Some(1));
        let holds = |machine: &Machine| machine.check_holds(&machine.load().unwrap().unwrap());
        let slots = one_slot(home.path());
        let check = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        assert!(holds(&looking).is_empty(), "no check waits");

        let mut waiting = Box::pin(slots.acquire(|_| {}));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let cpu = "waiting for the processors: 95% busy over the last minute, the ceiling is 90%";
        let full = "waiting for a check slot on this machine (1 check running)";
        assert_eq!(holds(&looking), [cpu, full]);
        assert_eq!(holds(&unlooking), [full]);
        unlooking.check_slots = None;
        assert!(holds(&unlooking).is_empty(), "it can't tell the slots");
        drop(check);
        assert_eq!(holds(&looking), [cpu], "a slot is free");

        // The home's volume has room, but not the one another waiting check runs on.
        let mut elsewhere = Box::pin(slots.acquire_with(Some(work.path()), false, |_| {}));
        assert!(futures_util::poll!(&mut elsewhere).is_pending());
        let disk = "waiting for disk space: 8.2 GiB free, the floor is 10 GiB";
        assert_eq!(holds(&looking), [disk, cpu]);
        assert!(holds(&unlooking).is_empty());
        drop(elsewhere);
        assert_eq!(holds(&looking), [cpu], "that check no longer waits");
    }

    #[test]
    fn the_machine_report_carries_its_resources_and_holds_tasks_when_short() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let root = tempfile::tempdir().unwrap();
        let worktrees = root.path().join("worktrees");
        std::fs::create_dir_all(worktrees.join("app")).unwrap();
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.volumes = vec![(worktrees.join("app"), 300 * GIB, 1000 * GIB)]);
        let machine = Machine::open(&root.path().join("home"))
            .unwrap()
            .with_worktrees(worktrees.clone())
            .with_gauge(gauge);

        let resources = machine.load().unwrap().unwrap().resources.unwrap();
        assert_eq!(resources.processors, Some(8));
        assert_eq!(
            (resources.memory_total, resources.memory_available),
            (Some(16 * GIB), Some(12 * GIB))
        );
        assert_eq!(resources.home_disk.map(|disk| disk.free), Some(400 * GIB));
        assert_eq!(
            resources.worktree_disks,
            [crate::protocol::DiskSpace {
                free: 300 * GIB,
                total: 1000 * GIB
            }]
        );
        assert_eq!(machine.hold_task(), None);

        // The gauge reads again after 30 seconds: a fresh one reads the shortage at once.
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.volumes = vec![(worktrees.join("app"), tenths(95), 100 * GIB)]);
        let machine = machine.with_gauge(gauge);
        assert_eq!(
            machine.hold_task().as_deref(),
            Some("waiting for disk space: 9.5 GiB free, the floor is 10 GiB")
        );
    }

    /// Issue #1614: the disk use an agent's machine report gives counts the model's session
    /// logs of its profile beside its worktrees, each measured on a thread of its own; told no
    /// session logs, it gives none.
    #[test]
    fn the_machine_reports_disk_use_counts_the_model_session_logs_beside_the_worktrees() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let root = tempfile::tempdir().unwrap();
        let worktrees = root.path().join("worktrees");
        let sessions = root.path().join("worker/copilot/session-state");
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| {
            r.size = 7 * GIB;
            r.sizes = vec![(sessions.clone(), tenths(15))];
        });
        let open = || {
            Machine::open(&root.path().join("home"))
                .unwrap()
                .with_worktrees(worktrees.clone())
                .with_gauge(gauge.clone())
        };
        let report = |machine: &Machine| machine.load().unwrap().unwrap().resources.unwrap();
        let machine = open().with_session_logs(sessions.clone());
        let mut resources = report(&machine);
        for _ in 0..500 {
            if resources.worktrees_size.is_some() && resources.session_logs_size.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            resources = report(&machine);
        }
        assert_eq!(
            (resources.worktrees_size, resources.session_logs_size),
            (Some(7 * GIB), Some(tenths(15)))
        );
        let summary = resources.summary();
        assert!(
            summary.ends_with("; worktrees: 7 GiB; model session logs: 1.5 GiB"),
            "{summary}"
        );
        assert_eq!(report(&open()).session_logs_size, None);
    }

    #[test]
    fn agents_on_one_machine_share_its_task_budget() {
        let home = tempfile::tempdir().unwrap();
        let budget = ResourceLimits {
            machine_tasks: Some(2),
            ..ResourceLimits::default()
        };
        let (a, b) = (
            Machine::open(home.path()).unwrap(),
            Machine::open(home.path()).unwrap(),
        );
        a.set_limits(budget);
        b.set_limits(budget);
        assert_eq!(a.hold_task(), None);
        let one = a.start_task().unwrap().expect("the machine has room");
        let two = b.start_task().unwrap().expect("the machine has room");
        let full = "waiting for a free slot on this machine: 2 of 2 in use";
        assert_eq!(a.hold_task().as_deref(), Some(full));
        assert_eq!(b.hold_task().as_deref(), Some(full));
        assert!(a.start_task().unwrap().is_none());
        assert!(b.start_task().unwrap().is_none());

        drop(one);
        assert_eq!(a.hold_task(), None, "a task finished");
        let three = b.start_task().unwrap().expect("a task finished");
        assert!(a.start_task().unwrap().is_none());
        assert_eq!(a.hold_task().as_deref(), Some(full));
        drop((two, three));
        assert!(a.start_task().unwrap().is_some());
    }

    #[test]
    fn under_the_disk_floor_idle_worktrees_lose_their_build_caches_oldest_first() {
        use crate::resources::fake::{FakeDisk, GIB};
        use std::time::SystemTime;
        let root = tempfile::tempdir().unwrap();
        let worktrees = root.path().join("worktrees");
        let cache = worktrees.join("app").join("boss").join(".cache");
        let minutes_ago = |minutes: u64| SystemTime::now() - Duration::from_secs(minutes * 60);
        let mut busy = None;
        for (number, used) in [(1, 30), (2, 10), (3, 20), (4, 40)] {
            fs::create_dir_all(cache.join(number.to_string())).unwrap();
            fs::write(cache.join(format!("{number}/build.bin")), [0u8; 3000]).unwrap();
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(cache.join(format!("{number}.lock")))
                .unwrap();
            lock.set_modified(minutes_ago(used)).unwrap();
            if number == 4 {
                // A task works in the least recently used one.
                lock.lock().unwrap();
                busy = Some(lock);
            }
        }
        // Each byte of a cache takes a MiB: the four take 11.7 GiB of a 100 GiB disk.
        let (fake, gauge) = crate::resources::fake::Fake::gauge();
        fake.set(|r| {
            r.disk = Some(FakeDisk {
                root: worktrees.clone(),
                total: 100 * GIB,
                free: 21_360 << 20,
                per_byte: 1 << 20,
            });
        });
        let machine = Machine::open(&root.path().join("home"))
            .unwrap()
            .with_worktrees(worktrees.clone())
            .with_gauge(gauge);

        assert_eq!(
            machine.clean_caches(),
            [
                "The disk of this agent's worktrees had 9.1 GiB free, under its floor of 10 GiB: removed the build caches of 2 idle worktrees, the least recently used first (app/boss/1, app/boss/3); 15 GiB free now"
            ]
        );
        let left = |number: u32| cache.join(number.to_string()).exists();
        assert_eq!(
            [left(1), left(2), left(3), left(4)],
            [false, true, false, true]
        );
        assert!(machine.clean_caches().is_empty(), "over the floor now");
        drop(busy);
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_waits_for_resources_saying_why_and_starts_when_they_clear() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let home = tempfile::tempdir().unwrap();
        let worktree = home.path().join("worktrees").join("app");
        let (fake, gauge) = Fake::gauge();
        let slots = CheckSlots {
            gauge: Some(gauge),
            ..one_slot(home.path())
        };
        fake.set(|r| r.memory = (16 * GIB, tenths(14)));
        let waits = std::sync::Mutex::new(Vec::new());
        let mut check = Box::pin(slots.acquire_with(Some(worktree.as_path()), false, |wait| {
            waits.lock().unwrap().push(wait)
        }));
        let wait_a_while = |seconds| tokio::time::sleep(Duration::from_secs(seconds));
        tokio::select! {
            _ = &mut check => panic!("the machine is short of memory"),
            () = wait_a_while(1) => {}
        }

        // Memory clears, but the volume of the check's folder runs short of space.
        fake.set(|r| {
            r.memory = (16 * GIB, 8 * GIB);
            r.volumes = vec![(worktree.clone(), tenths(82), 50 * GIB)];
        });
        tokio::select! {
            _ = &mut check => panic!("the check's volume is short of space"),
            () = wait_a_while(31) => {}
        }
        fake.set(|r| r.volumes.clear());
        let slot = tokio::time::timeout(Duration::from_secs(60), check)
            .await
            .expect("the check starts when the machine has room again")
            .unwrap();
        assert!(slot.waited.is_some());
        assert_eq!(
            *waits.lock().unwrap(),
            [
                SlotWait::Resources(
                    "waiting for memory: 1.4 GiB available, the floor is 2 GiB".into()
                ),
                SlotWait::Resources(
                    "waiting for disk space: 8.2 GiB free, the floor is 10 GiB".into()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn one_slot_admits_waiting_checks_in_ticket_order() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("check-slots");
        let slots = one_slot(home.path());
        let first = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let (mut second, mut third) = (None, None);
        assert!(matches!(
            slots.admit(&dir, &mut second, true, None).unwrap(),
            Admission::Waiting(1)
        ));
        assert!(matches!(
            slots.admit(&dir, &mut third, true, None).unwrap(),
            Admission::Waiting(1)
        ));
        drop(first);

        // Even when the newest waiter polls first, it can't overtake the older one.
        assert!(matches!(
            slots.admit(&dir, &mut third, true, None).unwrap(),
            Admission::Waiting(0)
        ));
        let Admission::Granted(second) = slots.admit(&dir, &mut second, true, None).unwrap() else {
            panic!("the oldest waiter should take the free slot");
        };
        assert!(matches!(
            slots.admit(&dir, &mut third, true, None).unwrap(),
            Admission::Waiting(1)
        ));
        drop(second);
        assert!(matches!(
            slots.admit(&dir, &mut third, true, None).unwrap(),
            Admission::Granted(_)
        ));
    }

    #[tokio::test]
    async fn a_perf_check_takes_every_slot_once_free_and_holds_back_the_checks_behind_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("check-slots");
        let slots = CheckSlots {
            limit: NonZeroUsize::new(2).unwrap(),
            ..one_slot(home.path())
        };
        let running = slots.acquire(|_| panic!("a slot is free")).await.unwrap();
        let (mut perf, mut other) = (None, None);
        // One slot is free, but the perf check waits for both, keeping its place in line.
        assert!(matches!(
            slots.admit_with(&dir, &mut perf, true, None, true).unwrap(),
            Admission::Waiting(1)
        ));
        assert!(matches!(
            slots.admit(&dir, &mut other, true, None).unwrap(),
            Admission::Waiting(1)
        ));
        drop(running);
        let Admission::Granted(locks) =
            slots.admit_with(&dir, &mut perf, true, None, true).unwrap()
        else {
            panic!("the perf check should take the free slots");
        };
        assert_eq!(locks.len(), 2);
        // While it runs, no other check starts, not even in a free-looking slot.
        assert!(matches!(
            slots.admit(&dir, &mut other, true, None).unwrap(),
            Admission::Waiting(2)
        ));
        drop(locks);
        assert!(matches!(
            slots.admit(&dir, &mut other, true, None).unwrap(),
            Admission::Granted(locks) if locks.len() == 1
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_waiter_cannot_hold_up_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut cancelled = Box::pin(slots.acquire(|wait| assert_eq!(wait, SlotWait::Queue(1))));
        let mut next = Box::pin(slots.acquire(|wait| assert_eq!(wait, SlotWait::Queue(1))));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(cancelled);
        drop(holder);
        let slot = tokio::time::timeout(Duration::from_secs(2), next)
            .await
            .unwrap()
            .unwrap();
        assert!(slot.waited.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_longer_than_a_checks_timeout_leaves_its_full_run_time() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let timeout = Duration::from_secs(5);
        let mut check = Box::pin(run_check_in(
            Ok(&slots),
            "test",
            "echo ready",
            home.path(),
            timeout,
            |state| {
                if let CheckProgress::Waiting(n) = state {
                    assert_eq!(n, 1);
                }
            },
        ));
        assert!(futures_util::poll!(&mut check).is_pending());
        tokio::time::advance(timeout * 2).await;
        assert!(futures_util::poll!(&mut check).is_pending());
        drop(holder);

        // The real shell, unlike the slot wait above, needs real time to start.
        tokio::time::resume();
        let (result, waited) = tokio::time::timeout(timeout * 2, check).await.unwrap();
        assert!(waited.unwrap() >= timeout * 2);
        assert!(
            result.passed && result.output.trim() == "ready",
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_check_releases_its_slot_on_timeout_and_cancellation() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let path = slot_path(&home.path().join("check-slots"), 1);
        let command = if cfg!(windows) {
            "ping -n 60 127.0.0.1 >nul"
        } else {
            "sleep 60"
        };
        let check =
            |timeout| run_check_in(Ok(&slots), "slow", command, home.path(), timeout, |_| {});
        let (timed_out, _) =
            tokio::time::timeout(Duration::from_secs(15), check(Duration::from_millis(100)))
                .await
                .unwrap();
        assert_eq!(timed_out.exit_code, None);
        assert!(timed_out.output.contains("timed out"), "{timed_out:?}");
        assert!(try_lock(&path).unwrap().is_some(), "released on timeout");

        let mut cancelled = Box::pin(check(Duration::from_secs(30)));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(
            try_lock(&path).unwrap().is_none(),
            "the running check holds its slot"
        );
        drop(cancelled);
        assert!(
            try_lock(&path).unwrap().is_some(),
            "released on cancellation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_released_lock_is_free_while_a_starting_child_has_a_copy_of_it() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slot-1.lock");
        let lock = try_lock(&path).unwrap().unwrap();
        let starting = std::thread::spawn(|| {
            let mut child = std::process::Command::new("true");
            // SAFETY: before running its program, the forked child only sleeps, which is
            // async-signal-safe and doesn't allocate.
            unsafe {
                child.pre_exec(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    Ok(())
                });
            }
            child.status()
        });
        // The child has forked by now, with a copy of the locked file, and is still sleeping.
        std::thread::sleep(Duration::from_millis(200));
        drop(lock);
        assert!(try_lock(&path).unwrap().is_some());
        assert!(starting.join().unwrap().unwrap().success());
    }

    async fn record_runs(history: &CheckHistory, millis: [u64; HISTORY_LEN]) {
        for millis in millis {
            history.record(unmeasured(millis)).await;
        }
    }

    fn unmeasured(millis: u64) -> RunDuration {
        RunDuration {
            millis,
            finished: true,
            overrun: None,
            cost: None,
        }
    }

    fn measured_result(millis: u64, cost: CheckCost) -> CheckResult {
        CheckResult {
            name: "test".into(),
            command: "simulated check".into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis,
            output: String::new(),
            cost: Some(cost),
        }
    }

    async fn assert_waits(queue: &CheckSlots, name: &str, command: &str) {
        let (report, waiting) = tokio::sync::oneshot::channel();
        let mut report = Some(report);
        let check = run_check_in(
            Ok(queue),
            name,
            command,
            &queue.home,
            Duration::from_secs(5),
            |state| {
                assert!(matches!(state, CheckProgress::Waiting(n) if n == queue.limit.get()));
                report.take().unwrap().send(()).unwrap();
            },
        );
        tokio::select! {
            _ = check => panic!("the check should wait for the occupied slot"),
            reported = tokio::time::timeout(Duration::from_secs(5), waiting) => {
                reported.expect("the check reports its wait").unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_check_with_a_slow_run_in_its_last_five_waits() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [45_000, 31_000, 1_000, 32_000, 1_000]).await;
        assert_waits(&slots, "test", "echo ready").await;

        history.record(unmeasured(30_000)).await;
        assert_waits(&slots, "test", "echo ready").await;
        history.record(unmeasured(29_999)).await;
        assert!(history.is_quick(), "three runs are now under the cutoff");
    }

    #[tokio::test]
    async fn a_check_without_five_runs_of_history_waits() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        assert_waits(&slots, "test", "echo ready").await;

        let history = slots.history("test", "echo ready");
        for _ in 0..4 {
            history.record(unmeasured(1_000)).await;
        }
        assert_waits(&slots, "test", "echo ready").await;
        history
            .record(RunDuration {
                finished: false,
                ..unmeasured(1_000)
            })
            .await;
        assert_waits(&slots, "test", "echo ready").await;
    }

    #[tokio::test]
    async fn changing_a_checks_command_starts_a_new_history() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [1_000; 5]).await;
        assert!(history.is_quick());
        assert_waits(&slots, "test", "echo changed").await;
        assert_waits(&slots, "different name", "echo ready").await;
    }

    #[tokio::test]
    async fn fmt_with_one_slow_run_starts_while_builds_hold_every_slot() {
        let home = tempfile::tempdir().unwrap();
        let slots = CheckSlots {
            limit: NonZeroUsize::new(2).unwrap(),
            ..one_slot(home.path())
        };
        let _build = slots.acquire(|_| panic!("a slot is free")).await.unwrap();
        let _other_build = slots.acquire(|_| panic!("a slot is free")).await.unwrap();
        let history = slots.history("fmt", "echo ready");
        record_runs(&history, [14_000, 23_000, 18_000, 25_000, 45_000]).await;
        assert!(history.is_quick());

        let (result, waited) = run_check_in(
            Ok(&slots),
            "fmt",
            "echo ready",
            home.path(),
            Duration::from_secs(30),
            |state| assert!(matches!(state, CheckProgress::Starting)),
        )
        .await;
        assert!(
            result.passed && result.output.trim() == "ready",
            "{result:?}"
        );
        assert_eq!(waited, None);
    }

    #[tokio::test]
    async fn a_zero_quick_cutoff_makes_a_quick_check_wait() {
        let home = tempfile::tempdir().unwrap();
        let mut slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [1_000; 5]).await;
        assert!(history.is_quick());

        slots.quick_secs = 0;
        assert_waits(&slots, "test", "echo ready").await;
    }

    /// #5195: changes without browser tests pass at once, and the next may build and run them.
    #[tokio::test]
    async fn the_check_of_a_changes_browser_tests_takes_a_slot_however_quick_its_last_runs() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let command = "node scripts/e2e-changed.mjs";
        let history = slots.history("e2e", command);
        record_runs(&history, [500; 5]).await;
        assert!(history.is_quick());
        assert_waits(&slots, "e2e", command).await;
    }

    #[tokio::test]
    async fn light_slotted_runs_make_a_check_quick_even_with_a_slow_median() {
        let home = tempfile::tempdir().unwrap();
        let mut slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "simulated check");
        let light = CheckCost {
            cpu_millis: Some(14_000),
            peak_memory: Some(540 << 20),
        };
        for (cpu_millis, peak_memory, stays_quick) in [
            (Some(30_000), light.peak_memory, false),
            (light.cpu_millis, Some(1 << 30), false),
            (None, light.peak_memory, false),
            (light.cpu_millis, None, false),
            (light.cpu_millis, light.peak_memory, true),
        ] {
            let cost = CheckCost {
                cpu_millis,
                peak_memory,
            };
            record_runs(&history, [45_000; 5]).await;
            for _ in 0..3 {
                assert!(!history.is_quick());
                history
                    .record_result(&measured_result(45_000, cost), None)
                    .await;
            }
            assert_eq!(history.is_quick(), stays_quick, "{cost:?}");
        }

        slots.quick_secs = 0;
        assert_waits(&slots, "test", "simulated check").await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_overrunning_quick_check_makes_the_next_run_wait() {
        let home = tempfile::tempdir().unwrap();
        let slots = CheckSlots {
            quick_secs: 120,
            ..one_slot(home.path())
        };
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "simulated check");
        record_runs(&history, [90_000; 5]).await;
        assert!(history.is_quick());

        let first = history.watch_quick(async {
            tokio::time::sleep(Duration::from_secs(70)).await;
            measured_result(
                70_000,
                CheckCost {
                    cpu_millis: Some(14_000),
                    peak_memory: Some(540 << 20),
                },
            )
        });
        tokio::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("the check is still running"),
            () = tokio::time::sleep(Duration::from_secs(59)) => {}
        }
        assert!(history.is_quick());
        tokio::select! {
            _ = &mut first => panic!("the check is still running after the overrun"),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        assert_waits(&slots, "test", "simulated check").await;

        let (result, overrun) = first.await;
        assert!(overrun.is_some());
        history.record_result(&result, overrun).await;
        assert_waits(&slots, "test", "simulated check").await;
        let durations = read_durations(&history.dir.join("durations.json")).unwrap();
        let runs = &durations[&history.check_id];
        assert_eq!(
            runs.iter().map(|run| run.millis).collect::<Vec<_>>(),
            [90_000, 90_000, 90_000, 90_000, 70_000],
        );
        assert!(
            !history.is_quick(),
            "the overrun stays slow even after it finishes"
        );
    }
}
