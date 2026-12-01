//! Requests idle sleep prevention for an agent's work, without keeping the display on.

use std::io;
use std::sync::{Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::profile::{KeepAwake, Profile};

const GRACE: Duration = Duration::from_secs(120);
const POWER_EVERY: Duration = Duration::from_secs(60);
// Catch CLI changes and notice if an inhibitor child exits.
const POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Plan,
    PeerTask,
}

#[derive(Clone, Copy, Default)]
struct Work {
    plans: usize,
    peer_tasks: usize,
    idle_until: Option<Instant>,
}

impl Work {
    fn active(self) -> bool {
        self.plans != 0 || self.peer_tasks != 0
    }

    fn pending(self, holding: bool, now: Instant) -> bool {
        self.active() || (holding && self.idle_until.is_some_and(|until| now < until))
    }

    fn count(&mut self, kind: Kind) -> &mut usize {
        match kind {
            Kind::Plan => &mut self.plans,
            Kind::PeerTask => &mut self.peer_tasks,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Power {
    Mains,
    Battery,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Status {
    Off,
    Idle,
    Holding,
    Battery,
    PowerUnknown,
    Unavailable,
}

fn decide(mode: KeepAwake, power: Power, work: Work, holding: bool, now: Instant) -> Status {
    match mode {
        KeepAwake::Off => Status::Off,
        _ if !work.pending(holding, now) => Status::Idle,
        KeepAwake::Always => Status::Holding,
        KeepAwake::PluggedIn => match power {
            Power::Mains => Status::Holding,
            Power::Battery => Status::Battery,
            Power::Unknown => Status::PowerUnknown,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Snapshot {
    pub(crate) mode: KeepAwake,
    pub(crate) status: Status,
    pub(crate) plans: usize,
    pub(crate) peer_tasks: usize,
}

impl Snapshot {
    fn new(mode: KeepAwake, status: Status, work: Work) -> Self {
        Self {
            mode,
            status,
            plans: work.plans,
            peer_tasks: work.peer_tasks,
        }
    }

    pub(crate) fn unavailable(mode: KeepAwake) -> Self {
        let status = if mode == KeepAwake::Off {
            Status::Off
        } else {
            Status::Unavailable
        };
        Self::new(mode, status, Work::default())
    }
}

/// Warn once until the machine is held awake again or the agent goes idle.
#[derive(Default)]
pub(crate) struct SleepWarnings {
    warned: bool,
}

impl SleepWarnings {
    pub(crate) fn update(&mut self, snapshot: Snapshot) -> Option<String> {
        let Snapshot {
            mode,
            status,
            plans,
            peer_tasks,
        } = snapshot;
        let reason = match status {
            Status::Holding | Status::Idle => {
                self.warned = false;
                return None;
            }
            Status::Off => return None,
            Status::Battery => "This machine runs on battery",
            Status::PowerUnknown => "This machine may be on battery",
            Status::Unavailable => "Proofkin couldn't keep this machine awake",
        };
        if self.warned || mode != KeepAwake::PluggedIn || (plans == 0 && peer_tasks == 0) {
            return None;
        }
        let mut work = Vec::new();
        match plans {
            0 => {}
            1 => work.push("1 plan".into()),
            n => work.push(format!("{n} plans")),
        }
        match peer_tasks {
            0 => {}
            1 => work.push("1 task for a peer".into()),
            n => work.push(format!("{n} tasks for peers")),
        }
        let work = work.join(" and ");
        let them = match (plans, peer_tasks) {
            (1, 0) => "the plan",
            (0, 1) => "the task",
            _ => "them",
        };
        let advice = if status == Status::Unavailable {
            "You can try keeping it awake on battery."
        } else {
            "Plug it in, or keep it awake on battery."
        };
        self.warned = true;
        Some(format!(
            "{reason} with {work} running; it may sleep and stop {them}. {advice}"
        ))
    }
}

enum Update {
    Started(Kind),
    Finished(Kind, Instant),
    Watch(UnboundedSender<Snapshot>),
    Refresh(oneshot::Sender<Snapshot>),
    Stop,
}

/// Held by one plan or admitted peer task, including while it waits for an answer.
#[must_use]
pub struct WorkGuard(Option<(mpsc::Sender<Update>, Kind)>);

impl WorkGuard {
    pub(crate) fn start(keeper: Option<&Keeper>, kind: Kind) -> Self {
        Self(keeper.and_then(|keeper| {
            keeper.updates.send(Update::Started(kind)).ok()?;
            Some((keeper.updates.clone(), kind))
        }))
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        if let Some((updates, kind)) = &self.0 {
            let _ = updates.send(Update::Finished(*kind, Instant::now()));
        }
    }
}

pub(crate) struct Keeper {
    updates: mpsc::Sender<Update>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Keeper {
    pub(crate) fn start(profile: Profile) -> io::Result<Self> {
        Self::start_with(profile, platform::available(), platform::Request::start)
    }

    fn start_with(
        profile: Profile,
        available: bool,
        start_request: impl FnMut() -> io::Result<platform::Request> + Send + 'static,
    ) -> io::Result<Self> {
        let (updates, rx) = mpsc::channel();
        // Windows holds and clears execution state on this same thread, not a Tokio worker.
        let thread = thread::Builder::new()
            .name("proofkin-keep-awake".into())
            .spawn(move || supervise(profile, rx, available, start_request))?;
        Ok(Self {
            updates,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// The UI needs every transition: even a brief return to idle rearms its warning.
    pub(crate) fn watch(&self) -> UnboundedReceiver<Snapshot> {
        let (tx, rx) = unbounded_channel();
        let _ = self.updates.send(Update::Watch(tx));
        rx
    }

    pub(crate) async fn refresh(&self) -> Option<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.updates.send(Update::Refresh(tx)).ok()?;
        rx.await.ok()
    }

    pub(crate) fn stop(&self) {
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = self.updates.send(Update::Stop);
            if thread.join().is_err() {
                eprintln!("the keep-awake thread stopped unexpectedly");
            }
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop();
    }
}

fn supervise(
    profile: Profile,
    updates: mpsc::Receiver<Update>,
    available: bool,
    mut start_request: impl FnMut() -> io::Result<platform::Request>,
) {
    let mut watcher: Option<UnboundedSender<Snapshot>> = None;
    let mut previous = None;
    let mut work = Work::default();
    let mut mode = profile.config.keep_awake;
    let mut power = Power::Unknown;
    let mut power_at = Instant::now();
    let mut retry_at = power_at;
    let mut request: Option<platform::Request> = None;
    let mut reply: Option<oneshot::Sender<Snapshot>> = None;
    let mut setting_error = false;

    loop {
        let now = Instant::now();
        match profile.reload() {
            Ok(profile) => {
                if profile.config.keep_awake != mode {
                    mode = profile.config.keep_awake;
                    power_at = now;
                }
                setting_error = false;
            }
            Err(error) if !setting_error => {
                eprintln!("could not read the keep-awake setting: {error:#}");
                setting_error = true;
            }
            Err(_) => {}
        }
        let check_power = available
            && !setting_error
            && mode == KeepAwake::PluggedIn
            && work.pending(request.is_some(), now);
        if check_power && now >= power_at {
            power = platform::power();
            power_at = now + POWER_EVERY;
        }
        let mut status = if mode != KeepAwake::Off && (!available || setting_error) {
            Status::Unavailable
        } else {
            decide(mode, power, work, request.is_some(), Instant::now())
        };
        if status == Status::Holding {
            if let Some(held) = request.as_mut()
                && let Err(error) = held.check()
            {
                eprintln!("the machine is no longer being kept awake: {error}");
                request = None;
                retry_at = now + POWER_EVERY;
            }
            if request.is_none() && work.active() && now >= retry_at {
                match start_request() {
                    Ok(held) => request = Some(held),
                    Err(error) => {
                        eprintln!("could not keep the machine awake: {error}");
                        retry_at = now + POWER_EVERY;
                    }
                }
            }
            if request.is_none() {
                status = Status::Unavailable;
            }
        } else {
            request = None;
            retry_at = now;
        }
        let current = Snapshot::new(mode, status, work);
        if previous != Some(current) {
            previous = Some(current);
            if watcher.as_ref().is_some_and(|tx| tx.send(current).is_err()) {
                watcher = None;
            }
        }
        if let Some(reply) = reply.take() {
            let _ = reply.send(current);
        }

        let mut next = now + POLL;
        if check_power {
            next = next.min(power_at);
        }
        if request.is_some()
            && let Some(until) = work.idle_until
        {
            next = next.min(until);
        }
        match updates.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Update::Started(kind)) => {
                *work.count(kind) += 1;
                work.idle_until = None;
            }
            Ok(Update::Finished(kind, when)) => {
                *work.count(kind) -= 1;
                if !work.active() {
                    work.idle_until = Some(when + GRACE);
                }
            }
            Ok(Update::Watch(tx)) => {
                watcher = Some(tx);
                previous = None;
            }
            Ok(Update::Refresh(tx)) => reply = Some(tx),
            Ok(Update::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{Power, io};

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }

    pub(super) fn available() -> bool {
        true
    }

    pub(super) fn power() -> Power {
        let mut status = SystemPowerStatus::default();
        // SAFETY: status is writable storage with the layout of SYSTEM_POWER_STATUS.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            Power::Unknown
        } else if status.battery_flag != 255 && status.battery_flag & 128 != 0 {
            Power::Mains // No system battery.
        } else {
            match status.ac_line_status {
                0 => Power::Battery,
                1 => Power::Mains,
                _ => Power::Unknown,
            }
        }
    }

    pub(super) struct Request;

    impl Request {
        pub(super) fn start() -> io::Result<Self> {
            // SAFETY: Only changes the current thread's execution state.
            if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
                return Err(io::Error::other("SetThreadExecutionState failed"));
            }
            Ok(Self)
        }

        pub(super) fn check(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            // SAFETY: The keeper drops this on the thread that held the request.
            if unsafe { SetThreadExecutionState(ES_CONTINUOUS) } == 0 {
                eprintln!("could not clear the keep-awake execution state");
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::env;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    use super::{Power, io};

    #[cfg(target_os = "macos")]
    pub(super) fn power() -> Power {
        let Ok(result) = Command::new("/usr/bin/pmset").args(["-g", "ps"]).output() else {
            return Power::Unknown;
        };
        if !result.status.success() {
            return Power::Unknown;
        }
        let text = String::from_utf8_lossy(&result.stdout);
        match text.lines().next().map(str::trim) {
            Some("Now drawing from 'AC Power'") => Power::Mains,
            Some("Now drawing from 'Battery Power'" | "Now drawing from 'UPS Power'") => {
                Power::Battery
            }
            _ => Power::Unknown,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn power() -> Power {
        super::power_supply(std::path::Path::new("/sys/class/power_supply"))
            .unwrap_or(Power::Unknown)
    }

    #[cfg(target_os = "macos")]
    pub(super) const PROGRAM: &str = "caffeinate";
    #[cfg(target_os = "linux")]
    pub(super) const PROGRAM: &str = "systemd-inhibit";

    pub(super) fn available() -> bool {
        env::var_os("PATH").is_none_or(|path| {
            env::split_paths(&path).any(|dir| {
                dir.join(PROGRAM)
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
        })
    }

    pub(super) struct Request(Child);

    impl Request {
        pub(super) fn start() -> io::Result<Self> {
            Self::with_command(Command::new(PROGRAM))
        }

        pub(super) fn with_command(mut cmd: Command) -> io::Result<Self> {
            #[cfg(target_os = "macos")]
            cmd.args(["-i", "-w", &std::process::id().to_string()]);
            #[cfg(target_os = "linux")]
            {
                cmd.args([
                    "--what=idle:sleep",
                    "--mode=block",
                    "--who=Proofkin",
                    "--why=Running plans or tasks for peers",
                    "sleep",
                    "infinity",
                ]);
                let parent = std::process::id() as libc::pid_t;
                // SAFETY: Only syscalls between fork and exec. Don't leave an inhibitor
                // holding sleep forever if Proofkin exits without cleanup.
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                            return Err(io::Error::last_os_error());
                        }
                        if libc::getppid() != parent {
                            return Err(io::Error::from_raw_os_error(libc::ESRCH));
                        }
                        Ok(())
                    });
                }
            }
            cmd.process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .map(Self)
                .map_err(|error| io::Error::new(error.kind(), format!("{PROGRAM}: {error}")))
        }

        pub(super) fn check(&mut self) -> io::Result<()> {
            match self.0.try_wait()? {
                Some(status) => Err(io::Error::other(format!("{PROGRAM} exited: {status}"))),
                None => Ok(()),
            }
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            match self.0.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(error) => {
                    eprintln!("could not check whether {PROGRAM} stopped: {error}");
                    return;
                }
            }
            // SAFETY: This unreaped child leads its own process group. Stop its sleep
            // command as well as the inhibitor, then reap the child before publishing.
            if unsafe { libc::killpg(self.0.id() as libc::pid_t, libc::SIGKILL) } == -1 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    eprintln!("could not stop {PROGRAM}: {error}");
                    return;
                }
            }
            if let Err(error) = self.0.wait() {
                eprintln!("could not reap {PROGRAM}: {error}");
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn power_supply(path: &std::path::Path) -> io::Result<Power> {
    use std::fs;

    let supplies = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Power::Mains),
        Err(error) => return Err(error),
    };
    let mut battery = false;
    for entry in supplies {
        let supply = entry?.path();
        match fs::read_to_string(supply.join("type"))?.trim() {
            "Mains" if fs::read_to_string(supply.join("online"))?.trim() == "1" => {
                return Ok(Power::Mains);
            }
            "Battery" => {
                // Some machines list an empty bay or a peripheral battery.
                let present = fs::read_to_string(supply.join("present"));
                let scope = fs::read_to_string(supply.join("scope"));
                battery |= !present.is_ok_and(|value| value.trim() == "0")
                    && !scope.is_ok_and(|value| value.trim() == "Device");
            }
            _ => {}
        }
    }
    Ok(if battery {
        Power::Battery
    } else {
        Power::Mains
    })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::{Power, io};

    pub(super) fn available() -> bool {
        false
    }

    pub(super) fn power() -> Power {
        Power::Unknown
    }

    pub(super) struct Request;

    impl Request {
        pub(super) fn start() -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no idle sleep inhibitor",
            ))
        }

        pub(super) fn check(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_warning_needs_active_work_and_plugged_in_mode() {
        let mut warnings = SleepWarnings::default();
        let battery = Snapshot {
            mode: KeepAwake::PluggedIn,
            status: Status::Battery,
            plans: 0,
            peer_tasks: 0,
        };
        for status in [Status::Battery, Status::PowerUnknown, Status::Unavailable] {
            assert_eq!(warnings.update(Snapshot { status, ..battery }), None);
            for mode in [KeepAwake::Off, KeepAwake::Always] {
                assert_eq!(
                    warnings.update(Snapshot {
                        mode,
                        status,
                        plans: 1,
                        ..battery
                    }),
                    None
                );
            }
        }
        assert!(
            warnings
                .update(Snapshot {
                    plans: 1,
                    ..battery
                })
                .is_some()
        );
    }

    #[test]
    fn sleep_risks_share_one_warning_until_idle_and_include_work_for_peers() {
        let mut warnings = SleepWarnings::default();
        let unknown = Snapshot {
            mode: KeepAwake::PluggedIn,
            status: Status::PowerUnknown,
            plans: 0,
            peer_tasks: 1,
        };
        assert_eq!(
            warnings.update(unknown).as_deref(),
            Some(concat!(
                "This machine may be on battery with 1 task for a peer running; it may sleep ",
                "and stop the task. Plug it in, or keep it awake on battery."
            ))
        );
        let unavailable = Snapshot {
            status: Status::Unavailable,
            plans: 1,
            ..unknown
        };
        assert_eq!(warnings.update(unavailable), None);
        assert_eq!(
            warnings.update(Snapshot {
                mode: KeepAwake::Off,
                status: Status::Off,
                ..unavailable
            }),
            None
        );
        assert_eq!(warnings.update(unavailable), None, "off didn't rearm it");
        assert_eq!(
            warnings.update(Snapshot {
                status: Status::Idle,
                peer_tasks: 0,
                ..unknown
            }),
            None
        );
        assert_eq!(
            warnings.update(unavailable).as_deref(),
            Some(concat!(
                "Proofkin couldn't keep this machine awake with 1 plan and 1 task for a peer ",
                "running; it may sleep and stop them. You can try keeping it awake on battery."
            ))
        );
    }

    #[test]
    fn keep_awake_requires_eligible_work_and_lingers_for_two_minutes() {
        let now = Instant::now();
        let plugged = KeepAwake::PluggedIn;
        let plan = Work {
            plans: 1,
            ..Work::default()
        };
        let task = Work {
            peer_tasks: 1,
            ..Work::default()
        };
        for work in [plan, task] {
            assert_eq!(
                decide(plugged, Power::Mains, work, false, now),
                Status::Holding
            );
            assert_eq!(
                decide(plugged, Power::Battery, work, true, now),
                Status::Battery
            );
            assert_eq!(
                decide(plugged, Power::Unknown, work, true, now),
                Status::PowerUnknown
            );
            assert_eq!(
                decide(KeepAwake::Always, Power::Battery, work, false, now),
                Status::Holding
            );
            assert_eq!(
                decide(KeepAwake::Off, Power::Mains, work, true, now),
                Status::Off
            );
        }
        assert_eq!(
            decide(KeepAwake::Always, Power::Mains, Work::default(), false, now),
            Status::Idle
        );
        let ended = Work {
            idle_until: Some(now + GRACE),
            ..Work::default()
        };
        let before = now + Duration::from_secs(119);
        let after = now + Duration::from_secs(120);
        assert_eq!(
            decide(plugged, Power::Mains, ended, true, before),
            Status::Holding
        );
        assert_eq!(
            decide(plugged, Power::Mains, ended, true, after),
            Status::Idle
        );
        assert_eq!(
            decide(plugged, Power::Battery, ended, true, before),
            Status::Battery
        );
        assert_eq!(
            decide(KeepAwake::Off, Power::Mains, ended, true, before),
            Status::Off
        );
        // The grace prolongs a request; it doesn't let an idle agent acquire one.
        assert_eq!(
            decide(plugged, Power::Mains, ended, false, before),
            Status::Idle
        );
    }

    #[test]
    fn linux_mains_and_machines_without_batteries_count_as_plugged_in() {
        let sys = tempfile::tempdir().unwrap();
        let mains = sys.path().join("AC");
        let battery = sys.path().join("BAT0");
        std::fs::create_dir(&mains).unwrap();
        std::fs::write(mains.join("type"), "Mains").unwrap();
        std::fs::write(mains.join("online"), "0").unwrap();
        assert_eq!(power_supply(sys.path()).unwrap(), Power::Mains);

        std::fs::create_dir(&battery).unwrap();
        std::fs::write(battery.join("type"), "Battery").unwrap();
        assert_eq!(power_supply(sys.path()).unwrap(), Power::Battery);
        std::fs::write(mains.join("online"), "1").unwrap();
        assert_eq!(power_supply(sys.path()).unwrap(), Power::Mains);
        std::fs::write(mains.join("online"), "0").unwrap();
        std::fs::write(battery.join("present"), "0").unwrap();
        assert_eq!(power_supply(sys.path()).unwrap(), Power::Mains);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_single_unix_inhibitor_survives_overlapping_work_and_stops_when_released() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(platform::PROGRAM);
        fs::write(
            &program,
            r#"#!/bin/sh
printf '%s\n' "$$" "$@" started >> "$WAKE_LOG"
exec /bin/sleep 600
"#,
        )
        .unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = Profile::open_in(dir.path(), "test").unwrap();
        profile.set_keep_awake(KeepAwake::Always).unwrap();
        let log = dir.path().join("log");
        let (path, child_log) = (dir.path().to_owned(), log.clone());
        let keeper = Keeper::start_with(profile.clone(), true, move || {
            let mut command = Command::new(platform::PROGRAM);
            command.envs([("PATH", &path), ("WAKE_LOG", &child_log)]);
            platform::Request::with_command(command)
        })
        .unwrap();
        assert_eq!(keeper.refresh().await.unwrap().status, Status::Idle);
        assert!(!log.exists());

        let plan = WorkGuard::start(Some(&keeper), Kind::Plan);
        let task = WorkGuard::start(Some(&keeper), Kind::PeerTask);
        let recorded = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(text) = fs::read_to_string(&log)
                    && text.lines().last() == Some("started")
                {
                    break text;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the inhibitor ran from the temporary PATH");
        let mut lines = recorded.lines();
        let pid: libc::pid_t = lines.next().unwrap().parse().unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(
            lines.collect::<Vec<_>>(),
            [
                "-i",
                "-w",
                std::process::id().to_string().as_str(),
                "started"
            ]
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            lines.collect::<Vec<_>>(),
            [
                "--what=idle:sleep",
                "--mode=block",
                "--who=Proofkin",
                "--why=Running plans or tasks for peers",
                "sleep",
                "infinity",
                "started",
            ]
        );
        let both = keeper.refresh().await.unwrap();
        assert_eq!(
            (both.status, both.plans, both.peer_tasks),
            (Status::Holding, 1, 1)
        );
        drop(plan);
        let only_task = keeper.refresh().await.unwrap();
        assert_eq!(
            (only_task.status, only_task.plans, only_task.peer_tasks),
            (Status::Holding, 0, 1)
        );
        drop(task);
        let grace = keeper.refresh().await.unwrap();
        assert_eq!(
            (grace.status, grace.plans, grace.peer_tasks),
            (Status::Holding, 0, 0)
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), recorded);
        // SAFETY: Signal 0 only checks whether this recorded child still exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);

        profile.set_keep_awake(KeepAwake::Off).unwrap();
        assert_eq!(keeper.refresh().await.unwrap().status, Status::Off);
        // SAFETY: Signal 0 only checks whether this recorded child still exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        assert_eq!(fs::read_to_string(&log).unwrap(), recorded);
    }
}
