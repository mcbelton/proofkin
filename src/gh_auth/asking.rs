//! Asking gh about its sign-ins, one call at a time (issue #4634).
//!
//! From 2.108.0, `gh auth token` and `gh auth status` renew an expired sign-in before they
//! answer, and each renewal replaces the credential gh keeps. Two at once, or one stopped
//! halfway, can leave gh with a credential GitHub no longer takes. So each call holds a lock
//! of the machine's while gh answers, whichever agent makes it, and is never ended: a caller
//! that is cancelled or stops waiting leaves gh to finish.
//!
//! An agent that stops asks gh nothing more and waits a while for the gh that answers
//! ([`finish_before_exit`]), as what runs the agent may end all it started. A service does: on
//! Windows with its supervisor's job, which gh leaves where the job lets it; on Linux with its
//! control group once the supervisor ends, so that waits longer for gh
//! ([`finish_before_service_ends`]). Killing the agent's whole process tree, or the machine
//! going down, can still stop a renewal halfway.
//!
//! The locks are the system's file locks, which end with the process that holds them. An
//! agent that is killed alone leaves its gh running, so gh has a hold of its own: its stdin is
//! a file beside the lock that only one can hold, taken before gh starts. The system frees it
//! once gh, and any program that runs gh, has ended, and the next holder waits for that.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::profile::INHERITED_CREDENTIAL_VARS;

/// How often a call looks whether its turn has come, or its caller has gone.
const TURN_POLL: Duration = Duration::from_millis(50);
/// The name of the lock over every account.
const EVERY: &str = "every";
/// The extension of the files the gh processes that answer hold.
const RUNNING: &str = "running";
/// How long an agent that stops waits for the gh that answers.
const EXIT_WAIT: Duration = Duration::from_secs(10);
/// How long the supervisor of a service that ends waits for the gh its agents left answering:
/// as long as a caller does. The systemd unit gives a stop longer.
const SERVICE_EXIT_WAIT: Duration = super::ANSWER_WAIT;

/// Lets calls start gh until this process is to end, and counts those that run.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    ended: Condvar,
}

#[derive(Default)]
struct GateState {
    running: usize,
    closed: bool,
}

/// A gh that runs, for its [`Gate`].
struct Entered<'a>(&'a Gate);

impl Gate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self) -> Result<Entered<'_>> {
        let mut state = self.state();
        if state.closed {
            bail!("this agent is stopping, so it asks the GitHub CLI nothing more");
        }
        state.running += 1;
        Ok(Entered(self))
    }

    /// Lets no more gh start, and waits at most `wait` for those that run; whether all ended.
    fn close(&self, wait: Duration) -> bool {
        let mut state = self.state();
        state.closed = true;
        let (state, _) = self
            .ended
            .wait_timeout_while(state, wait, |state| state.running > 0)
            .unwrap_or_else(PoisonError::into_inner);
        state.running == 0
    }
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        self.0.state().running -= 1;
        self.0.ended.notify_all();
    }
}

static GATE: LazyLock<Arc<Gate>> = LazyLock::new(Arc::default);

/// Asks gh nothing more in this process, which is about to end, and waits up to 10 seconds for
/// the gh that answers, so what ends with this process doesn't cut a renewal short. It blocks.
pub fn finish_before_exit() {
    if !GATE.close(EXIT_WAIT) {
        eprintln!(
            "the GitHub CLI still answers after {} s; the agent stops without it",
            EXIT_WAIT.as_secs()
        );
    }
}

/// Waits up to 2 minutes, once a service's agent has ended, for each gh of this user's that
/// still answers: that of the agent, or of one of its digital workers. For a supervisor whose
/// own end has the system end all its service started. It blocks.
pub(crate) fn finish_before_service_ends() {
    if !none_runs(&lock_folder(Path::new("gh"), &[]), SERVICE_EXIT_WAIT) {
        eprintln!(
            "the GitHub CLI still answers after {} s; the service ends without it",
            SERVICE_EXIT_WAIT.as_secs()
        );
    }
}

/// Waits at most `wait` until no gh holds a file in `folder`; whether none does.
fn none_runs(folder: &Path, wait: Duration) -> bool {
    let started = Instant::now();
    loop {
        // One that can't be looked at isn't waited for: nothing says that a gh runs.
        let files = running_files(folder).unwrap_or_default();
        if !files
            .iter()
            .any(|path| matches!(hold(path, false), Ok(None)))
        {
            return true;
        }
        if started.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(TURN_POLL);
    }
}

/// The files in `folder` that each gh that answers holds, and any that an ended one left.
fn running_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension() == Some(OsStr::new(RUNNING)) {
            files.push(path);
        }
    }
    Ok(files)
}

/// The sign-ins a call to gh may renew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Renews {
    Account {
        host: String,
        login: String,
    },
    /// Any of them: `gh auth status`, or `gh auth token` for whichever account is active.
    Any,
}

/// What gh said. Its output may be a token, so this has no `Debug`.
pub(super) struct Said {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// The folder of the locks for `program` run with `prefix` before gh's arguments. Every agent
/// of this user shares one in the user's own home, whatever `PROOFKIN_HOME` says and whichever
/// program or script `PROOFKIN_GH` names, as they share gh's sign-ins. A test's fake
/// has other sign-ins: `PROOFKIN_TEST_GH_LOCKS` names its folder, and one run through its
/// interpreter (only tests give a `prefix`) has a folder among the temporary files.
pub(super) fn lock_folder(program: &Path, prefix: &[String]) -> PathBuf {
    if let Some(folder) = std::env::var_os("PROOFKIN_TEST_GH_LOCKS").filter(|v| !v.is_empty()) {
        return folder.into();
    }
    if !prefix.is_empty() {
        let mut parts = vec![program.as_os_str().as_encoded_bytes()];
        parts.extend(prefix.iter().map(String::as_bytes));
        return std::env::temp_dir().join(format!("proofkin-gh-locks-{}", name_of(&parts)));
    }
    crate::profile::gh_locks_root().unwrap_or_else(|_| {
        crate::profile::data_root()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("gh-locks")
    })
}

/// A file name for `parts`, which may hold anything.
fn name_of(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    data_encoding::HEXLOWER.encode(&hash.finalize()[..16])
}

/// The locks a call holds, released when dropped or when this process ends.
struct Held {
    folder: PathBuf,
    /// The name of the lock the file its gh holds goes by.
    name: String,
    _account: Option<File>,
    _every: File,
}

impl Held {
    /// Waits for the locks for `renews`: an account's own, then a share of the one over every
    /// account, so calls about other accounts go on; or all of that one. In that order, only
    /// the call whose turn it is holds a share, and those behind it don't keep out a call
    /// about every account. None: the caller has `gone` first.
    fn take(folder: &Path, renews: &Renews, gone: &AtomicBool) -> Result<Option<Self>> {
        make_folder(folder).with_context(|| format!("creating {}", folder.display()))?;
        let open = |name: &str| {
            let path = folder.join(format!("{name}.lock"));
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(&path)
                .with_context(|| format!("opening {}", path.display()))
        };
        let locking = || format!("locking gh's sign-ins in {}", folder.display());
        let (name, account) = match renews {
            Renews::Account { host, login } => {
                let (host, login) = (host.to_lowercase(), login.to_lowercase());
                let name = name_of(&[host.as_bytes(), login.as_bytes()]);
                let file = open(&name)?;
                let locked = in_turn(gone, || taken(file.try_lock())).with_context(locking)?;
                if locked.is_none() {
                    return Ok(None);
                }
                (name, Some(file))
            }
            Renews::Any => (EVERY.to_owned(), None),
        };
        let every = open(EVERY)?;
        let locked = in_turn(gone, || {
            taken(match account {
                Some(_) => every.try_lock_shared(),
                None => every.try_lock(),
            })
        })
        .with_context(locking)?;
        Ok(locked.map(|()| Self {
            folder: folder.to_owned(),
            name,
            _account: account,
            _every: every,
        }))
    }

    /// The file its gh holds while it runs.
    fn running(&self) -> PathBuf {
        self.folder.join(format!("{}.{RUNNING}", self.name))
    }

    /// Waits until each gh an ended agent left answering about the same accounts has
    /// finished, unless the caller has `gone` first. An error: that can't be told.
    fn wait_for_left(&self, gone: &AtomicBool) -> Result<()> {
        let left = if self.name == EVERY {
            running_files(&self.folder)
                .with_context(|| format!("reading {}", self.folder.display()))?
        } else {
            vec![
                self.running(),
                self.folder.join(format!("{EVERY}.{RUNNING}")),
            ]
        };
        for path in left {
            match in_turn(gone, || hold(&path, false)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                held => {
                    let held = held.with_context(|| {
                        format!("waiting for the gh that holds {}", path.display())
                    })?;
                    if held.is_none() {
                        return Ok(());
                    }
                    // Windows deletes no file that is held.
                    drop(held);
                    let _ = fs::remove_file(&path);
                }
            }
        }
        Ok(())
    }

    /// Starts `command`, which holds its file from before it runs until it has ended. None: the
    /// caller has `gone` first. When the file can't be held, nothing starts, as the next holder
    /// couldn't tell that it runs.
    fn start(&self, mut command: Command, gone: &AtomicBool) -> Result<Option<Child>> {
        let path = self.running();
        let running = in_turn(gone, || hold(&path, true))
            .with_context(|| format!("holding {} for it", path.display()))?;
        let Some(running) = running else {
            return Ok(None);
        };
        let child = spawn(command.stdin(running));
        // It keeps a handle of the file.
        drop(command);
        if child.is_err() {
            let _ = fs::remove_file(&path);
        }
        Ok(Some(child?))
    }
}

/// Starts `command` in a process group of its own, so Ctrl+C that ends the agent doesn't stop a
/// renewal halfway; on Windows also outside the agent's job, if that lets it leave, and with a
/// console of its own (no window), as the agent's ends with the job.
fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const ERROR_ACCESS_DENIED: i32 = 5;
        const OWN: u32 = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
        command.creation_flags(OWN | CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                command.creation_flags(OWN).spawn()
            }
            started => started,
        }
    }
    #[cfg(not(windows))]
    {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        command.spawn()
    }
}

/// Takes the file at `path`, created if `create`, for whoever has the handle or a copy of it.
/// None: another has it.
fn hold(path: &Path, create: bool) -> io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    // Windows' file locks end with the process that took them, so a child can't keep one. A
    // file opened for one handle alone stays so for the child's copy.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        match options.share_mode(0).open(path) {
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
            file => file.map(Some),
        }
    }
    #[cfg(not(windows))]
    {
        let file = options.open(path)?;
        Ok(taken(file.try_lock())?.map(|()| file))
    }
}

/// None: another has the lock.
fn taken(lock: Result<(), TryLockError>) -> io::Result<Option<()>> {
    match lock {
        Ok(()) => Ok(Some(())),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// What `take` takes once it can. None: the caller has `gone` first.
fn in_turn<T>(
    gone: &AtomicBool,
    mut take: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<Option<T>> {
    while !gone.load(Ordering::Acquire) {
        match take() {
            Ok(None) => std::thread::sleep(TURN_POLL),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
    Ok(None)
}

fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(folder)
}

/// A call to gh its caller waits for. Dropping it stops the wait, not gh.
pub(super) struct Asked {
    gone: Arc<AtomicBool>,
    begun: Arc<AtomicBool>,
}

impl Asked {
    /// Whether its turn came, so that gh may have read the sign-in already.
    pub(super) fn has_begun(&self) -> bool {
        self.begun.load(Ordering::SeqCst)
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Release);
    }
}

/// Runs `command`, a `gh auth token` or `gh auth status`, on a thread of its own once it holds
/// the locks in `folder` for what it `renews`, and gives `done` what gh said after releasing
/// them. A caller that has gone before its turn came starts nothing; once started, gh always
/// finishes.
pub(super) fn ask(
    folder: PathBuf,
    renews: Renews,
    command: Command,
    done: impl FnOnce(Result<Said>) + Send + 'static,
) -> io::Result<Asked> {
    ask_through(GATE.clone(), folder, renews, command, done)
}

fn ask_through(
    gate: Arc<Gate>,
    folder: PathBuf,
    renews: Renews,
    command: Command,
    done: impl FnOnce(Result<Said>) + Send + 'static,
) -> io::Result<Asked> {
    let gone = Arc::new(AtomicBool::new(false));
    let begun = Arc::new(AtomicBool::new(false));
    let asked = Asked {
        gone: gone.clone(),
        begun: begun.clone(),
    };
    std::thread::Builder::new()
        .name("gh-sign-in".to_owned())
        .spawn(move || {
            let said = answer(&gate, &folder, &renews, command, &gone, &begun);
            if let Some(said) = said.transpose() {
                done(said);
            }
        })?;
    Ok(asked)
}

/// What gh said, or None if the caller has `gone` before its turn came. It has `begun` from
/// just before gh starts.
fn answer(
    gate: &Gate,
    folder: &Path,
    renews: &Renews,
    command: Command,
    gone: &AtomicBool,
    begun: &AtomicBool,
) -> Result<Option<Said>> {
    let Some(held) = Held::take(folder, renews, gone)? else {
        return Ok(None);
    };
    held.wait_for_left(gone)?;
    let running = format!(
        "running the GitHub CLI ({})",
        command.get_program().display()
    );
    let _entered = gate.enter()?;
    begun.store(true, Ordering::SeqCst);
    let child = held.start(prepared(command), gone);
    let Some(child) = child.with_context(|| running.clone())? else {
        return Ok(None);
    };
    let out = child.wait_with_output();
    let _ = fs::remove_file(held.running());
    let out = out.context(running)?;
    Ok(Some(Said {
        status: out.status,
        stdout: out.stdout,
        stderr: out.stderr,
    }))
}

fn prepared(mut command: Command) -> Command {
    command
        .env("GH_PROMPT_DISABLED", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // gh's own sign-in, not a token from this environment.
    for var in INHERITED_CREDENTIAL_VARS {
        command.env_remove(var);
    }
    command
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::super::expiring_gh::ExpiringGh;
    use super::*;

    const WAIT: Duration = Duration::from_secs(60);

    fn octo() -> Renews {
        Renews::Account {
            host: "github.com".to_owned(),
            login: "octo".to_owned(),
        }
    }

    /// `gh auth token` for octo, with this fake.
    fn token_command(gh: &ExpiringGh) -> Command {
        let (program, prefix) = gh.command();
        let mut command = Command::new(program);
        command
            .args(prefix)
            .args(super::super::token_args("github.com", "octo"));
        command
    }

    /// A fake whose octo sign-in has expired, and takes `slow_ms` to renew.
    fn expired(dir: &Path, slow_ms: u64) -> ExpiringGh {
        let gh = ExpiringGh::new(dir);
        gh.sign_in("github.com", "octo", Some(3600));
        gh.set("slow_ms", slow_ms.into());
        gh.pass(3600);
        gh
    }

    fn asking(gh: &ExpiringGh, renews: Renews) -> (Asked, mpsc::Receiver<Result<Said>>) {
        asking_through(&Arc::default(), gh, renews)
    }

    fn asking_through(
        gate: &Arc<Gate>,
        gh: &ExpiringGh,
        renews: Renews,
    ) -> (Asked, mpsc::Receiver<Result<Said>>) {
        let (tx, answer) = mpsc::channel();
        let done = move |said| {
            let _ = tx.send(said);
        };
        let asked = ask_through(gate.clone(), gh.locks(), renews, token_command(gh), done);
        (asked.unwrap(), answer)
    }

    /// Waits until the fake is renewing a sign-in.
    fn wait_until_it_renews(gh: &ExpiringGh) {
        let started = std::time::Instant::now();
        while gh.report().running == 0 {
            assert!(started.elapsed() < WAIT, "{:?}", gh.report());
            std::thread::sleep(TURN_POLL);
        }
    }

    #[test]
    fn an_agent_that_stops_waits_for_the_gh_that_renews_and_starts_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let gh = expired(dir.path(), 3000);
        let gate = Arc::default();
        let (asked, answer) = asking_through(&gate, &gh, octo());
        wait_until_it_renews(&gh);
        // Its caller stops with the agent.
        drop(asked);
        assert!(!gate.close(Duration::ZERO));
        assert!(gate.close(WAIT));
        assert!(answer.recv_timeout(WAIT).unwrap().is_ok());

        let (_asked, answer) = asking_through(&gate, &gh, octo());
        assert!(answer.recv_timeout(WAIT).unwrap().is_err());
        let report = gh.report();
        assert_eq!((report.asked, report.refreshes), (1, 1), "{report:?}");
        assert_eq!((report.running, report.killed), (0, 0), "{report:?}");
    }

    /// The agent's own wait is over by then, and gh may be a digital worker's.
    #[test]
    fn a_service_that_ends_waits_for_the_gh_its_agents_left_answering() {
        let dir = tempfile::tempdir().unwrap();
        let gh = expired(dir.path(), 3000);
        assert!(none_runs(&gh.locks(), Duration::ZERO), "gh never ran");
        let (asked, _answer) = asking(&gh, octo());
        wait_until_it_renews(&gh);
        drop(asked);
        assert!(!none_runs(&gh.locks(), Duration::ZERO));
        assert!(none_runs(&gh.locks(), WAIT));
        let report = gh.report();
        assert_eq!((report.running, report.refreshes), (0, 1), "{report:?}");
        assert_eq!(report.killed, 0, "{report:?}");
    }

    /// The test runs itself again as the agent, in the job of a service's supervisor.
    #[cfg(windows)]
    #[tokio::test]
    async fn gh_finishes_when_a_service_ends_its_agent_on_windows() {
        const AGENT_IN: &str = "PROOFKIN_TEST_AGENT_IN_JOB";
        const NAME: &str =
            "gh_auth::asking::tests::gh_finishes_when_a_service_ends_its_agent_on_windows";
        if let Some(dir) = std::env::var_os(AGENT_IN).map(PathBuf::from) {
            while !dir.join("in-job").exists() {
                std::thread::sleep(TURN_POLL);
            }
            let (_asked, answer) = asking(&ExpiringGh::open(&dir), octo());
            let _ = answer.recv_timeout(WAIT);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let gh = expired(dir.path(), 3000);
        let mut agent = tokio::process::Command::new(std::env::current_exe().unwrap());
        agent.args(["--exact", NAME]).env(AGENT_IN, dir.path());
        let job = crate::service::windows::Job::new(&mut agent).unwrap();
        let mut agent = agent.stdout(Stdio::null()).spawn().unwrap();
        job.attach(&mut agent).unwrap();
        fs::write(dir.path().join("in-job"), "").unwrap();
        wait_until_it_renews(&gh);
        drop(job);
        tokio::time::timeout(WAIT, agent.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(gh.report().running, 1, "gh was ended with its agent");

        // The next agent waits for the gh the ended one left.
        let (_asked, answer) = asking(&gh, octo());
        assert!(answer.recv_timeout(WAIT).unwrap().is_ok());
        let report = gh.report();
        assert_eq!((report.asked, report.refreshes), (2, 1), "{report:?}");
        assert_eq!((report.overlaps, report.killed), (0, 0), "{report:?}");
    }

    #[test]
    fn a_call_whose_caller_has_gone_stops_waiting_for_its_turn() {
        let dir = tempfile::tempdir().unwrap();
        let gh = expired(dir.path(), 0);
        for (holder, waiting) in [
            (octo(), octo()),
            (octo(), Renews::Any),
            (Renews::Any, octo()),
        ] {
            let held = Held::take(&gh.locks(), &holder, &AtomicBool::new(false));
            let held = held.unwrap().unwrap();
            let (asked, answer) = asking(&gh, waiting);
            let early = answer.recv_timeout(Duration::from_millis(200));
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            drop(asked);
            // Its thread ends without an answer while the lock is still held.
            let ended = answer.recv_timeout(WAIT);
            assert!(matches!(ended, Err(mpsc::RecvTimeoutError::Disconnected)));
            drop(held);
        }
        assert_eq!(gh.report().asked, 0);
    }

    /// As when an agent ends right after it started gh, before it does anything else.
    #[test]
    fn gh_holds_its_turn_itself_from_its_start_so_the_next_call_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        for (number, next) in [octo(), Renews::Any].into_iter().enumerate() {
            let gh = expired(&dir.path().join(number.to_string()), 1500);
            let here = AtomicBool::new(false);
            let held = Held::take(&gh.locks(), &octo(), &here).unwrap().unwrap();
            let left = held.start(prepared(token_command(&gh)), &here).unwrap();
            drop(held);

            let (_asked, answer) = asking(&gh, next);
            let said = answer.recv_timeout(WAIT).unwrap().unwrap();
            let kept = gh.kept_token("github.com", "octo");
            assert_eq!(String::from_utf8(said.stdout).unwrap().trim(), kept);
            assert!(left.unwrap().wait().unwrap().success());
            let report = gh.report();
            assert_eq!((report.asked, report.refreshes), (2, 1), "{report:?}");
            assert_eq!((report.overlaps, report.killed), (0, 0), "{report:?}");
        }
    }

    #[test]
    fn gh_isnt_started_when_the_next_call_couldnt_tell_that_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let gh = expired(dir.path(), 0);
        let held = Held::take(&gh.locks(), &octo(), &AtomicBool::new(false));
        // Nothing can hold a folder.
        fs::create_dir(held.unwrap().unwrap().running()).unwrap();
        let (_asked, answer) = asking(&gh, octo());
        assert!(answer.recv_timeout(WAIT).unwrap().is_err());
        assert_eq!(gh.report().asked, 0);
    }
}
