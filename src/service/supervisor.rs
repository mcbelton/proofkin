use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::watch;

use super::{
    RESTART_EXIT, SERVICE_ENV, lock_supervisor, profile_args, read_settings, remove, settings_path,
};
use crate::Profile;
use crate::upgrade::{PeerUpdater, ReleaseUpdater, deploys};

const LOG_LIMIT: u64 = 10_000_000;
const INSTANCE_POLL: Duration = Duration::from_secs(1);

/// `api_base` is where releases come from, to go back to an earlier one (#4743).
pub async fn run(name: &str, api_base: reqwest::Url) -> Result<()> {
    crate::profile::validate_name(name)?;
    // The sign-in entry's working directory identifies the profile even when the
    // scheduler didn't inherit the PROOFKIN_HOME used to install the entry.
    let cwd = std::env::current_dir()?;
    let profile = if let Some(root) = cwd.parent().filter(|root| {
        root.file_name() == Some(OsStr::new("profiles"))
            && cwd.file_name() == Some(OsStr::new(name))
    }) {
        Profile::open_in(root, name)?
    } else {
        Profile::open(name)?
    };
    let Some(settings) = read_settings(&settings_path(&profile))? else {
        anyhow::bail!("no service arguments saved for profile '{name}'");
    };
    let Some(_lock) = lock_supervisor(&profile)? else {
        return Ok(());
    };
    // Keep the installed path, not a handle to the old image: an upgrade replaces
    // this file while the supervisor keeps running.
    let exe = std::env::current_exe().context("finding the installed Proofkin executable")?;
    let updater = ReleaseUpdater::current(&profile, api_base)?;
    let home = super::agent_home(&profile)?;
    #[cfg(windows)]
    super::windows::configure_console()?;

    let path = agent_path(
        settings.path.as_deref(),
        std::env::var_os("PATH").as_deref(),
    )?;
    let command = || {
        let mut child = Command::new(&exe);
        child
            .args(profile_args(name))
            .args(&settings.args)
            .current_dir(&settings.working_dir);
        Command::env(&mut child, "PROOFKIN_HOME", &home);
        Command::env(&mut child, SERVICE_ENV, "1");
        child
    };
    #[cfg(unix)]
    let stop = on_terminate()?;
    // Windows ends the supervisor itself.
    #[cfg(not(unix))]
    let stop = watch::channel(false).1;
    let ended = supervise(
        &profile,
        command,
        path.as_deref(),
        Retry::default(),
        tokio::time::sleep,
        stop,
        updater.as_ref().map(|updater| updater as &dyn PeerUpdater),
    )
    .await;
    // systemd ends what is left in the service's control group once this process has ended.
    if cfg!(target_os = "linux") {
        tokio::task::spawn_blocking(crate::gh_auth::finish_before_service_ends).await?;
    }
    ended
}

/// Becomes true once the scheduler asks this process to end.
#[cfg(unix)]
fn on_terminate() -> Result<watch::Receiver<bool>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let (asked, stop) = watch::channel(false);
    tokio::spawn(async move {
        terminate.recv().await;
        let _ = asked.send(true);
    });
    Ok(stop)
}

/// Waits until `stop` is true: for good, if nothing can set it any more.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending().await
    }
}

fn agent_path(saved: Option<&OsStr>, inherited: Option<&OsStr>) -> Result<Option<OsString>> {
    let Some(saved) = saved else {
        return Ok(None);
    };
    let mut entries: Vec<_> = std::env::split_paths(saved).collect();
    for path in inherited.into_iter().flat_map(std::env::split_paths) {
        if !entries.contains(&path) {
            entries.push(path);
        }
    }
    Ok(Some(
        std::env::join_paths(entries).context("joining the agent's PATH")?,
    ))
}

/// How long to wait before starting again something that stopped on its own: `initial`
/// at first, doubling after each failure up to `max`, and `initial` again after a run
/// that lasted `reset_after`.
#[derive(Clone, Copy, Debug)]
pub struct Retry {
    pub initial: Duration,
    pub max: Duration,
    pub reset_after: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(5),
            max: Duration::from_secs(300),
            reset_after: Duration::from_secs(600),
        }
    }
}

impl Retry {
    /// The wait before the next start, given the wait before this one and how long it
    /// ran.
    pub fn after_run(&self, delay: Duration, running: Duration) -> Duration {
        if running >= self.reset_after {
            self.initial
        } else {
            delay
        }
    }
}

/// Runs the agent, starting it again when it stops on its own. A version that an automatic
/// release deployed and that doesn't start goes back to the one before through `updater`.
async fn supervise(
    profile: &Profile,
    command: impl Fn() -> Command,
    path: Option<&OsStr>,
    retry: Retry,
    mut sleep: impl AsyncFnMut(Duration),
    mut stop: watch::Receiver<bool>,
    updater: Option<&dyn PeerUpdater>,
) -> Result<()> {
    let mut log = Log::open(&profile.dir, LOG_LIMIT)?;
    let mut delay = retry.initial;
    let mut starts = 0;
    loop {
        // The agent still takes its own exclusive lock, closing the race with a
        // copy started by hand between this check and the child's startup.
        while profile.is_running() {
            tokio::select! {
                () = sleep(INSTANCE_POLL) => {}
                () = stopped(&mut stop) => return Ok(()),
            }
        }
        let started = Instant::now();
        let mut child = command();
        if let Some(path) = path {
            child.env("PATH", path);
        }
        let (result, too_slow) = tokio::select! {
            result = run_child(child, &mut log, &mut stop) => (result, false),
            () = deploys::overdue(profile), if updater.is_some() => {
                (Err(anyhow::anyhow!(deploys::too_slow())), true)
            }
        };
        if *stop.borrow() {
            return result.map(drop);
        }
        delay = retry.after_run(delay, started.elapsed());
        if too_slow {
            starts = deploys::STARTS;
        } else if started.elapsed() >= retry.reset_after {
            starts = 0;
        }
        let problem = match result {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) if status.code() == Some(i32::from(RESTART_EXIT)) => {
                starts = 0;
                continue;
            }
            Ok(status) => status.to_string(),
            Err(error) => format!("{error:#}"),
        };
        if let Some(updater) = updater {
            match deploys::start_failed(profile, updater, &mut starts, &problem).await {
                Ok(Some(back)) => {
                    log.append(format!("{back}\n").as_bytes())?;
                    (starts, delay) = (0, retry.initial);
                    continue;
                }
                Ok(None) => {}
                Err(error) => log.append(format!("{error:#}\n").as_bytes())?,
            }
        }
        log.append(
            format!(
                "Agent stopped: {problem}. Restarting in {} s.\n",
                delay.as_secs()
            )
            .as_bytes(),
        )?;
        tokio::select! {
            () = sleep(delay) => {}
            () = stopped(&mut stop) => return Ok(()),
        }
        delay = (delay * 2).min(retry.max);
    }
}

/// Asks the agent to end as it does when it is stopped itself. Windows has no such request for
/// a process without a console, so there it is ended.
fn ask_to_end(child: &mut Child) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // It hasn't been waited for, so the ID is still its own.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    #[cfg(not(unix))]
    child.start_kill()?;
    Ok(())
}

/// Runs the agent until it ends, and asks it to end once `stop` is true.
async fn run_child(
    mut command: Command,
    log: &mut Log,
    stop: &mut watch::Receiver<bool>,
) -> Result<ExitStatus> {
    #[cfg(windows)]
    let job = super::windows::Job::new(&mut command)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting the agent")?;
    #[cfg(windows)]
    job.attach(&mut child)?;
    let mut stdout = child.stdout.take().expect("agent stdout was piped");
    let mut stderr = child.stderr.take().expect("agent stderr was piped");
    let output = async {
        let (mut out, mut err) = ([0; 8192], [0; 8192]);
        let (mut out_open, mut err_open) = (true, true);
        while out_open || err_open {
            tokio::select! {
                n = stdout.read(&mut out), if out_open => {
                    let n = n?;
                    out_open = n != 0;
                    log.append(&out[..n])?;
                }
                n = stderr.read(&mut err), if err_open => {
                    let n = n?;
                    err_open = n != 0;
                    log.append(&err[..n])?;
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::pin!(output);
    let (mut drained, mut asked) = (false, false);
    let status = loop {
        tokio::select! {
            status = child.wait() => break status?,
            result = &mut output, if !drained => {
                result?;
                drained = true;
            }
            () = stopped(stop), if !asked => {
                asked = true;
                ask_to_end(&mut child)?;
            }
        }
    };
    #[cfg(windows)]
    drop(job);
    // Drain output already written without waiting indefinitely for a descendant
    // that inherited the agent's pipe to close it.
    if !drained && let Ok(result) = tokio::time::timeout(Duration::from_millis(100), output).await {
        result?;
    }
    Ok(status)
}

struct Log {
    path: PathBuf,
    file: Option<File>,
    len: u64,
    limit: u64,
}

impl Log {
    fn open(dir: &Path, limit: u64) -> Result<Self> {
        let path = dir.join("service.log");
        let file = Self::append_file(&path)?;
        let len = file.metadata()?.len();
        let mut log = Self {
            path,
            file: Some(file),
            len,
            limit,
        };
        if len >= limit {
            log.rotate()?;
        }
        Ok(log)
    }

    fn append_file(path: &Path) -> Result<File> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(path)
            .with_context(|| format!("opening {}", path.display()))
    }

    fn rotate(&mut self) -> Result<()> {
        drop(self.file.take());
        let old = self.path.with_file_name("service.log.1");
        remove(&old)?;
        fs::rename(&self.path, &old).context("rotating service.log")?;
        self.file = Some(Self::append_file(&self.path)?);
        self.len = 0;
        Ok(())
    }

    fn append(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            if self.len == self.limit {
                self.rotate()?;
            }
            let n = bytes.len().min((self.limit - self.len) as usize);
            self.file
                .as_mut()
                .context("service log is closed")?
                .write_all(&bytes[..n])
                .with_context(|| format!("writing {}", self.path.display()))?;
            self.len += n as u64;
            bytes = &bytes[n..];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test]
    async fn supervisor_waits_for_the_profile_retries_failures_and_upgrade_then_stops_on_success() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        let mut existing = Some(profile.lock_instance().unwrap());
        let attempts = Cell::new(0);
        let exits = [1, 2, 75, 4, 5, 0];
        let command = || {
            let attempt = attempts.get();
            attempts.set(attempt + 1);
            let mut agent = Command::new("node");
            agent.args([
                "-e",
                "console.log('output'); console.error('error output'); process.exitCode = Number(process.argv[1]);",
                &exits[attempt].to_string(),
            ]);
            agent
        };
        let ms = Duration::from_millis;
        let retry = Retry {
            initial: ms(4),
            max: ms(12),
            reset_after: Duration::from_secs(60),
        };
        let mut waits = Vec::new();
        let sleep = async |delay| {
            if delay == INSTANCE_POLL {
                assert_eq!(attempts.get(), 0, "must wait for the other agent");
                drop(existing.take());
            } else {
                tokio::time::sleep(delay).await;
            }
            waits.push((attempts.get(), delay));
        };
        let never = watch::channel(false).1;
        tokio::time::timeout(
            Duration::from_secs(30),
            supervise(&profile, command, None, retry, sleep, never, None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(attempts.get(), exits.len());
        assert_eq!(
            waits,
            [
                (0, INSTANCE_POLL),
                (1, ms(4)),
                (2, ms(8)),
                (4, ms(12)),
                (5, ms(12))
            ]
        );
        let output = fs::read_to_string(profile.dir.join("service.log")).unwrap();
        assert_eq!(
            output.lines().filter(|line| *line == "output").count(),
            exits.len()
        );
        assert_eq!(
            output
                .lines()
                .filter(|line| *line == "error output")
                .count(),
            exits.len()
        );
    }

    #[tokio::test]
    async fn a_deployed_release_that_keeps_failing_to_start_goes_back_to_the_version_before() {
        use crate::upgrade::deploys::tests::{Install, v};

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        profile.save().unwrap();
        let install = Install::of("1.2.4");
        deploys::try_version(&profile, v("1.2.4"), v("1.2.3")).unwrap();
        let runs = std::cell::RefCell::new(Vec::new());
        let command = || {
            let installed = install.installed.lock().unwrap().clone();
            // Only the version before runs.
            let code = i32::from(installed != "proofkin 1.2.3");
            runs.borrow_mut().push(installed);
            let mut agent = Command::new("node");
            agent.args(["-e", &format!("process.exitCode = {code}")]);
            agent
        };
        let sleep = async |_| ();
        let never = watch::channel(false).1;
        let retry = Retry::default();
        let updater = Some(&install as &dyn PeerUpdater);
        let supervising = supervise(&profile, command, None, retry, sleep, never, updater);
        tokio::time::timeout(Duration::from_secs(60), supervising)
            .await
            .unwrap()
            .unwrap();
        let (new, old) = ("proofkin 1.2.4", "proofkin 1.2.3");
        assert_eq!(*runs.borrow(), [new, new, new, old]);
        assert!(deploys::refuse(&profile, v("1.2.4")).is_err());
        let log = fs::read_to_string(profile.dir.join("service.log")).unwrap();
        assert!(
            log.contains("v1.2.3, the last version that ran, was installed again"),
            "{log}"
        );
    }

    #[tokio::test]
    async fn a_stopped_supervisor_asks_its_agent_to_end_waits_for_it_and_starts_no_other() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        profile.save().unwrap();
        let log = profile.dir.join("service.log");
        let attempts = Cell::new(0);
        let command = || {
            attempts.set(attempts.get() + 1);
            let mut agent = Command::new("node");
            agent.args([
                "-e",
                "process.on('SIGTERM', () => setTimeout(() => { console.log('finished'); process.exit(3); }, 300)); setInterval(() => {}, 1000); console.log('ready');",
            ]);
            agent
        };
        let (ask, stop) = watch::channel(false);
        let asking = async {
            while !fs::read_to_string(&log).is_ok_and(|said| said.contains("ready")) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            ask.send(true).unwrap();
        };
        let sleep = tokio::time::sleep;
        let retry = Retry::default();
        let supervising = supervise(&profile, command, None, retry, sleep, stop, None);
        let both = async { tokio::join!(supervising, asking) };
        let (ended, ()) = tokio::time::timeout(Duration::from_secs(30), both)
            .await
            .unwrap();
        ended.unwrap();
        assert_eq!(attempts.get(), 1);
        // Windows has no signal to ask it with.
        #[cfg(unix)]
        assert!(fs::read_to_string(&log).unwrap().contains("finished"));
    }

    #[tokio::test]
    async fn supervised_agent_uses_saved_path_before_missing_scheduler_entries() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        profile.save().unwrap();
        let installed = home.path().join("install shell tools");
        let shared = home.path().join("shared tools");
        let scheduler = home.path().join("scheduler tools");
        let saved = std::env::join_paths([&installed, &shared]).unwrap();
        let parent_path = std::env::var_os("PATH").unwrap();
        let inherited = std::env::join_paths(
            [&shared, &scheduler, &scheduler]
                .into_iter()
                .cloned()
                .chain(std::env::split_paths(&parent_path)),
        )
        .unwrap();
        let path = agent_path(Some(&saved), Some(&inherited)).unwrap();
        let command = || {
            let mut agent = Command::new("node");
            agent.args(["-e", "console.log(JSON.stringify(process.env.PATH));"]);
            agent
        };
        tokio::time::timeout(
            Duration::from_secs(30),
            supervise(
                &profile,
                command,
                path.as_deref(),
                Retry::default(),
                tokio::time::sleep,
                watch::channel(false).1,
                None,
            ),
        )
        .await
        .unwrap()
        .unwrap();

        let log = fs::read_to_string(profile.dir.join("service.log")).unwrap();
        let actual: String = serde_json::from_str(&log).unwrap();
        let entries: Vec<_> = std::env::split_paths(OsStr::new(&actual)).collect();
        assert!(entries.starts_with(&[installed, shared.clone(), scheduler.clone()]));
        assert!(!entries[3..].contains(&shared));
        assert!(!entries[3..].contains(&scheduler));
    }

    #[test]
    fn retry_delay_resets_to_five_seconds_after_ten_minutes() {
        let retry = Retry::default();
        let secs = Duration::from_secs;
        assert_eq!(retry.max, secs(300));
        assert_eq!(retry.after_run(secs(120), secs(599)), secs(120));
        assert_eq!(retry.after_run(secs(120), secs(600)), secs(5));
    }

    #[test]
    fn service_log_rolls_during_a_run_and_replaces_the_old_rollover() {
        let home = tempfile::tempdir().unwrap();
        let mut log = Log::open(home.path(), 8).unwrap();
        log.append(b"01234567abcdefghXYZ").unwrap();
        assert_eq!(fs::read(home.path().join("service.log")).unwrap(), b"XYZ");
        assert_eq!(
            fs::read(home.path().join("service.log.1")).unwrap(),
            b"abcdefgh"
        );
        drop(log);
        let mut log = Log::open(home.path(), 8).unwrap();
        log.append(b"12345!").unwrap();
        assert_eq!(fs::read(home.path().join("service.log")).unwrap(), b"!");
        assert_eq!(
            fs::read(home.path().join("service.log.1")).unwrap(),
            b"XYZ12345"
        );
    }
}
