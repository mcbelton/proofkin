use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::audit::WorkspaceProcesses;
use crate::evidence::{end_process_trees, live_parent, process_is_live};

/// A served task can use more than one worktree, for example when it maintains a PR.
pub(super) struct Leftovers {
    start: Option<Arc<TaskStart>>,
    report: Mutex<Option<WorkspaceProcesses>>,
}

impl Leftovers {
    pub(super) fn new() -> Self {
        Self {
            start: TaskStart::capture().map(Arc::new),
            report: Mutex::default(),
        }
    }

    fn add(&self, found: WorkspaceProcesses) {
        merge(&mut self.report.lock().unwrap(), found);
    }

    pub(super) fn into_report(self) -> Option<WorkspaceProcesses> {
        self.report.into_inner().unwrap()
    }
}

/// Adds the processes `found` to those of `report`.
fn merge(report: &mut Option<WorkspaceProcesses>, mut found: WorkspaceProcesses) {
    if let Some(report) = report {
        report.count += found.count;
        report.programs.append(&mut found.programs);
        report.programs.sort_unstable();
        report.programs.dedup();
    } else {
        *report = Some(found);
    }
}

struct TaskStart {
    // Order snapshots even when their process timestamps are in the same second.
    captured: Instant,
    seconds: u64,
    running: HashSet<ProcessIdentity>,
}

type ProcessIdentity = (Pid, u64, Option<Pid>);

/// Windows reuses a freed PID at once, so a process started in the same whole second can
/// take a PID that was in the task's start snapshot. Its parent there is fixed at creation
/// and tells them apart. Elsewhere a parent changes when it exits, and PIDs aren't reused
/// that quickly.
fn identity(process: &Process) -> ProcessIdentity {
    let parent = if cfg!(windows) {
        process.parent()
    } else {
        None
    };
    (process.pid(), process.start_time(), parent)
}

impl TaskStart {
    fn capture() -> Option<Self> {
        let captured = Instant::now();
        let seconds = process_clock()?;
        // sysinfo gives start times in whole seconds. A process in the first second
        // might have been running before the task, even if the timestamps match.
        let running = process_snapshot(UpdateKind::Never)?
            .processes()
            .values()
            .filter(|process| process.start_time() >= seconds)
            .map(identity)
            .collect();
        Some(Self {
            captured,
            seconds,
            running,
        })
    }
}

fn process_clock() -> Option<u64> {
    // On Linux, use the same separately rounded boot time and uptime as process start times.
    #[cfg(target_os = "linux")]
    let clock =
        System::boot_time().and_then(|boot_time| System::uptime().map(|uptime| boot_time + uptime));
    #[cfg(not(target_os = "linux"))]
    let clock = std::time::UNIX_EPOCH
        .elapsed()
        .map(|elapsed| elapsed.as_secs());

    match clock {
        Ok(seconds) => Some(seconds),
        Err(error) => {
            eprintln!("could not read process clock for task cleanup: {error}");
            None
        }
    }
}

struct FolderTasks {
    // The shallowest folder covers the group, even after its own tasks end.
    root: PathBuf,
    count: usize,
    start: Option<Arc<TaskStart>>,
    /// What [`Workspaces::end_session`] stopped, for the last task's report.
    stopped: Option<WorkspaceProcesses>,
}

impl FolderTasks {
    fn add(&mut self, count: usize, start: &Option<Arc<TaskStart>>) {
        self.count += count;
        if let Some(start) = start
            && self
                .start
                .as_ref()
                .is_none_or(|current| start.captured < current.captured)
        {
            self.start = Some(start.clone());
        }
    }
}

/// The tasks that use a worktree: one, and its pull request's.
#[derive(Default)]
struct WorktreeTasks {
    count: usize,
    start: Option<Arc<TaskStart>>,
    /// What [`Workspaces::end_session`] stopped, for the next task's report that ends.
    stopped: Option<WorkspaceProcesses>,
}

#[derive(Default)]
struct ActiveWorkspaces {
    folders: Vec<FolderTasks>,
    worktrees: HashMap<PathBuf, WorktreeTasks>,
}

pub(super) struct Workspaces {
    active: Mutex<ActiveWorkspaces>,
    /// The provider bridge now: a frozen one is replaced (#4360).
    bridge_pid: Box<dyn Fn() -> Option<u32> + Send + Sync>,
}

impl Workspaces {
    pub(super) fn new(bridge_pid: impl Fn() -> Option<u32> + Send + Sync + 'static) -> Self {
        Self {
            active: Mutex::default(),
            bridge_pid: Box::new(bridge_pid),
        }
    }

    pub(super) fn worktree<'a>(&'a self, path: &Path, report: &'a Leftovers) -> Workspace<'a> {
        let path = path.canonicalize().ok();
        if let Some(path) = &path {
            let mut active = self.active.lock().unwrap();
            let tasks = active.worktrees.entry(path.clone()).or_default();
            tasks.count += 1;
            if tasks.start.is_none() {
                tasks.start.clone_from(&report.start);
            }
        }
        Workspace {
            workspaces: self,
            path,
            scope: Scope::Worktree,
            report,
        }
    }

    pub(super) fn folder<'a>(&'a self, path: &Path, report: &'a Leftovers) -> Workspace<'a> {
        // Group aliases and overlapping folders for provider cleanup only.
        let path = path.canonicalize().ok();
        if let Some(path) = &path {
            let mut active = self.active.lock().unwrap();
            if let Some(group) = active
                .folders
                .iter_mut()
                .find(|group| path.starts_with(&group.root))
            {
                group.add(1, &report.start);
            } else {
                let mut group = FolderTasks {
                    root: path.clone(),
                    count: 1,
                    start: report.start.clone(),
                    stopped: None,
                };
                // A new outer folder can join several previously separate groups.
                active.folders.retain_mut(|other| {
                    if other.root.starts_with(path) {
                        group.add(other.count, &other.start);
                        if let Some(stopped) = other.stopped.take() {
                            merge(&mut group.stopped, stopped);
                        }
                        false
                    } else {
                        true
                    }
                });
                active.folders.push(group);
            }
        }
        Workspace {
            workspaces: self,
            path,
            scope: Scope::Folder,
            report,
        }
    }

    /// Stops what the task's model session left running in `path`, once it stopped answering
    /// and before the task's next attempt works there (#4360). In a folder other tasks work in
    /// too, whose processes can't be told from its own, everything stays until they end.
    pub(super) fn end_session(&self, path: &Path) {
        let Ok(path) = path.canonicalize() else {
            return;
        };
        let start = {
            let active = self.active.lock().unwrap();
            active.worktrees.get(&path).map(|tasks| tasks.start.clone())
        };
        if let Some(start) = start {
            let found = start.and_then(|start| {
                stop_leftovers(&path, Scope::Worktree, &start, (self.bridge_pid)(), &[])
            });
            let mut active = self.active.lock().unwrap();
            if let (Some(tasks), Some(found)) = (active.worktrees.get_mut(&path), found) {
                merge(&mut tasks.stopped, found);
            }
            return;
        }
        let mut active = self.active.lock().unwrap();
        let ActiveWorkspaces { folders, worktrees } = &mut *active;
        let Some(group) = folders
            .iter_mut()
            .find(|group| path.starts_with(&group.root))
        else {
            return;
        };
        if group.count > 1 {
            eprintln!(
                "left a silent model session's processes in {}: other tasks work there too",
                path.display()
            );
            return;
        }
        let worktrees: Vec<_> = worktrees.keys().map(PathBuf::as_path).collect();
        if let Some(found) = group.start.as_ref().and_then(|start| {
            stop_leftovers(
                &group.root,
                Scope::Folder,
                start,
                (self.bridge_pid)(),
                &worktrees,
            )
        }) {
            merge(&mut group.stopped, found);
        }
    }

    /// Whether a task works in folder `path` itself now (not in a worktree of its own), in a
    /// folder that holds it, or in one it holds.
    pub(super) fn in_folder(&self, path: &Path) -> bool {
        let Ok(path) = path.canonicalize() else {
            return false;
        };
        let active = self.active.lock().unwrap();
        active
            .folders
            .iter()
            .any(|group| path.starts_with(&group.root) || group.root.starts_with(&path))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Worktree,
    Folder,
}

/// Held while the task uses the directory, and dropped before its worktree (if any).
pub(super) struct Workspace<'a> {
    workspaces: &'a Workspaces,
    path: Option<PathBuf>,
    scope: Scope,
    report: &'a Leftovers,
}

impl Workspace<'_> {
    fn clean(&self, path: &Path, start: Option<&TaskStart>, worktrees: &[&Path]) {
        if let Some(start) = start
            && let Some(found) = stop_leftovers(
                path,
                self.scope,
                start,
                (self.workspaces.bridge_pid)(),
                worktrees,
            )
        {
            self.report.add(found);
        }
    }
}

impl Drop for Workspace<'_> {
    fn drop(&mut self) {
        let Some(path) = &self.path else { return };
        if self.scope == Scope::Worktree {
            // Leave this worktree registered until its own sweep has finished.
            self.clean(path, self.report.start.as_deref(), &[]);
            let mut active = self.workspaces.active.lock().unwrap();
            let tasks = active.worktrees.get_mut(path).expect("registered worktree");
            if let Some(stopped) = tasks.stopped.take() {
                self.report.add(stopped);
            }
            tasks.count -= 1;
            if tasks.count == 0 {
                active.worktrees.remove(path);
            }
            return;
        }
        let mut active = self.workspaces.active.lock().unwrap();
        let index = active
            .folders
            .iter()
            .position(|group| path.starts_with(&group.root))
            .expect("registered folder");
        let group = &mut active.folders[index];
        group.count -= 1;
        if group.count == 0 {
            let mut group = active.folders.swap_remove(index);
            if let Some(stopped) = group.stopped.take() {
                self.report.add(stopped);
            }
            let worktrees: Vec<_> = active.worktrees.keys().map(PathBuf::as_path).collect();
            // Hold the lock through cleanup so a new overlapping workspace can't start.
            self.clean(&group.root, group.start.as_deref(), &worktrees);
        }
    }
}

fn process_snapshot(cwd: UpdateKind) -> Option<System> {
    let mut system = match System::new() {
        Ok(system) => system,
        Err(error) => {
            eprintln!("could not inspect processes for task cleanup: {error}");
            return None;
        }
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks().with_cwd(cwd),
    );
    Some(system)
}

fn named(process: &Process, names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| process.name().eq_ignore_ascii_case(OsStr::new(name)))
}

fn live_ancestors<'a>(system: &'a System, process: &Process) -> impl Iterator<Item = &'a Process> {
    let mut seen = HashSet::from([process.pid()]);
    std::iter::successors(live_parent(system, process), move |parent| {
        live_parent(system, parent)
    })
    .take_while(move |parent| seen.insert(parent.pid()))
}

fn stop_leftovers(
    path: &Path,
    scope: Scope,
    start: &TaskStart,
    bridge_pid: Option<u32>,
    active_worktrees: &[&Path],
) -> Option<WorkspaceProcesses> {
    let end = process_clock()?;
    let mut system = process_snapshot(UpdateKind::Always)?;
    let agent = Pid::from_u32(std::process::id());
    let bridge = bridge_pid.map(Pid::from_u32);
    let copilot: Vec<_> = system
        .processes()
        .values()
        .filter(|process| {
            named(
                process,
                &[
                    "copilot-runtime",
                    "copilot-runtime.exe",
                    "copilot",
                    "copilot.exe",
                ],
            )
        })
        .collect();
    let mut protected = HashSet::new();
    for pid in std::iter::once(agent)
        .chain(bridge)
        .chain(copilot.iter().map(|process| process.pid()))
    {
        // A launcher of a shared provider is part of the server, not a task's shell. Only
        // live parents count: Windows soon gives an exited ancestor's PID to a new process,
        // which may be one the task left behind.
        protected.insert(pid);
        if let Some(process) = system.process(pid) {
            protected.extend(live_ancestors(&system, process).map(Process::pid));
        }
    }

    let mut providers = HashSet::new();
    if scope == Scope::Folder {
        // Protection above is deliberately broad. To attribute a process to this agent
        // we need a live bridge child or a runtime whose nearest agent is this one.
        if let Some(bridge) = bridge.and_then(|pid| system.process(pid))
            && process_is_live(bridge)
            && live_parent(&system, bridge).is_some_and(|parent| parent.pid() == agent)
        {
            providers.insert(bridge.pid());
        }
        if let Some(current) = system.process(agent) {
            for runtime in copilot.into_iter().filter(|p| process_is_live(p)) {
                let owner = live_ancestors(&system, runtime).find(|parent| {
                    parent.pid() == agent
                        || parent.name().eq_ignore_ascii_case(current.name())
                        || named(parent, &["proofkin", "proofkin.exe"])
                });
                if owner.is_some_and(|parent| parent.pid() == agent) {
                    providers.insert(runtime.pid());
                }
            }
        }
    }

    let within_task = |process: &Process| {
        let time = process.start_time();
        (start.seconds..=end).contains(&time) && !start.running.contains(&identity(process))
    };
    let locate = |cwd: &Path| {
        (
            cwd.starts_with(path),
            active_worktrees
                .iter()
                .any(|worktree| cwd.starts_with(worktree)),
        )
    };
    #[cfg(windows)]
    let mut directories = HashMap::new();
    #[cfg(windows)]
    let mut locate = |cwd: &Path| {
        // Windows reports DOS paths, possibly with a different spelling from the share.
        *directories.entry(cwd.to_owned()).or_insert_with(|| {
            cwd.canonicalize()
                .map_or((false, false), |cwd| locate(&cwd))
        })
    };
    let mut worktree_processes = Vec::new();
    let mut roots = Vec::new();
    let mut programs = Vec::new();
    for (&pid, process) in system.processes() {
        if !protected.contains(&pid)
            && process_is_live(process)
            && within_task(process)
            && (scope == Scope::Worktree
                || live_ancestors(&system, process)
                    .find(|parent| protected.contains(&parent.pid()))
                    .is_some_and(|parent| providers.contains(&parent.pid())))
            && let Some(cwd) = process.cwd()
        {
            let (inside, in_worktree) = locate(cwd);
            if in_worktree {
                worktree_processes.push(pid);
            } else if inside {
                roots.push(pid);
                programs.push(crate::redact::redact(&process.name().to_string_lossy()).0);
            }
        }
    }
    // Also leave worktree processes alone when a selected root is their ancestor.
    protected.extend(worktree_processes);
    if !roots.is_empty() && !end_process_trees(&mut system, &roots, &protected, within_task) {
        eprintln!(
            "could not stop every leftover process in {}",
            path.display()
        );
    }
    let count = programs.len();
    programs.sort_unstable();
    programs.dedup();
    Some(WorkspaceProcesses { count, programs })
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    use super::*;

    /// #4360: what a silent session left running goes before the task's next attempt, while
    /// the task goes on, and the task's report counts it. In a folder another task works in
    /// too, it stays: it may be the other's.
    #[tokio::test]
    async fn a_silent_sessions_processes_stop_before_the_tasks_next_attempt() {
        for worktree in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path();
            // A provider that runs a session's command once told to, and ends with it.
            let mut provider = if cfg!(windows) {
                let mut command = Command::new("cmd.exe");
                command.args(["/d", "/c", "set", "/p", "go=", "&", "powershell.exe"]);
                command.args(["-NoProfile", "-Command", "echo up; Start-Sleep 120"]);
                command
            } else {
                let mut command = Command::new("sh");
                command.args(["-c", "read go; sh -c 'echo up; exec sleep 120'; true"]);
                command
            };
            let mut provider = provider
                .current_dir(path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let pid = provider.id();
            let workspaces = Workspaces::new(move || pid);
            let report = Leftovers::new();
            let task = if worktree {
                workspaces.worktree(path, &report)
            } else {
                workspaces.folder(path, &report)
            };
            let mut stdin = provider.stdin.take().unwrap();
            stdin.write_all(b"go\n").await.unwrap();
            let mut lines = BufReader::new(provider.stdout.take().unwrap()).lines();
            assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("up"));
            if !worktree {
                let other = Leftovers::new();
                let other_task = workspaces.folder(path, &other);
                workspaces.end_session(path);
                let limit = std::time::Duration::from_millis(500);
                let ended = tokio::time::timeout(limit, provider.wait()).await;
                assert!(ended.is_err(), "it may be the other task's");
                drop(other_task);
            }
            workspaces.end_session(path);
            let limit = std::time::Duration::from_secs(20);
            let ended = tokio::time::timeout(limit, provider.wait()).await;
            assert!(ended.is_ok(), "worktree {worktree}: it was left running");
            drop(task);
            let report = report.into_report().unwrap();
            assert!(report.count > 0, "worktree {worktree}");
        }
    }

    #[tokio::test]
    async fn a_worktree_cleanup_leaves_processes_that_predate_the_task() {
        // Use the guard directly: on Windows a live cwd can prevent Git from reusing
        // the worktree slot, so a new task would otherwise get a different path.
        let directory = tempfile::tempdir().unwrap();
        let mut command = if cfg!(windows) {
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 120"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("120");
            command
        };
        let mut previous = command
            .current_dir(directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let report = Leftovers::new();
        let workspaces = Workspaces::new(|| None);
        drop(workspaces.worktree(directory.path(), &report));
        assert!(previous.try_wait().unwrap().is_none());
        assert_eq!(report.into_report().unwrap().count, 0);
        previous.kill().await.unwrap();
    }
}
