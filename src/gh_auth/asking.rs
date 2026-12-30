//! Asking gh about its sign-ins, one call at a time (issue #4634).
//!
//! From 2.108.0, `gh auth token` and `gh auth status` renew an expired sign-in before they
//! answer, and each renewal replaces the credential gh keeps. Two at once, or one stopped
//! halfway, can leave gh with a credential GitHub no longer takes. So each call holds a lock
//! of the machine's while gh answers, whichever agent makes it, and is never ended: a caller
//! that is cancelled or stops waiting leaves gh to finish.
//!
//! The locks are the system's file locks, which end with the process that holds them. An
//! agent that ends while gh answers leaves gh running, so the holder records gh's process
//! beside the lock, and the next holder waits until that process has ended.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::profile::{INHERITED_CREDENTIAL_VARS, InstanceProcess};

/// How often a holder looks whether the gh an ended agent left has finished.
const LEFT_POLL: Duration = Duration::from_millis(50);
/// The name of the lock over every account.
const EVERY: &str = "every";
/// The extension of the records of the gh processes that answer.
const RECORD: &str = "running";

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
/// of this user shares one in the account's own Proofkin home, whatever `PROOFKIN_HOME` says,
/// as they share gh's sign-ins. A script in gh's place (tests' stand-ins) has other sign-ins,
/// and so a folder of its own among the temporary files.
pub(super) fn lock_folder(program: &Path, prefix: &[String]) -> PathBuf {
    let replaced = crate::profile::env_setting_os("GH").is_some_and(|gh| gh == program.as_os_str());
    if !prefix.is_empty() || (replaced && is_script(program)) {
        let mut parts = vec![program.as_os_str().as_encoded_bytes()];
        parts.extend(prefix.iter().map(String::as_bytes));
        return std::env::temp_dir().join(format!("proofkin-gh-locks-{}", name_of(&parts)));
    }
    crate::profile::default_data_root()
        .or_else(|_| crate::profile::data_root())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("gh-locks")
}

fn is_script(program: &Path) -> bool {
    let by_name = program
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ["cmd", "bat"].iter().any(|e| ext.eq_ignore_ascii_case(e)));
    by_name || {
        let mut start = [0; 2];
        File::open(program)
            .and_then(|mut file| io::Read::read_exact(&mut file, &mut start))
            .is_ok_and(|()| &start == b"#!")
    }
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
    /// The name of the lock its record goes by.
    name: String,
    _account: Option<File>,
    _every: File,
}

impl Held {
    /// Waits for the locks for `renews`: an account's own, then a share of the one over every
    /// account, so calls about other accounts go on; or all of that one. In that order, only
    /// the call whose turn it is holds a share, and those behind it don't keep out a call
    /// about every account.
    fn take(folder: &Path, renews: &Renews) -> Result<Self> {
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
                uninterrupted(|| file.lock()).with_context(locking)?;
                (name, Some(file))
            }
            Renews::Any => (EVERY.to_owned(), None),
        };
        let every = open(EVERY)?;
        match account {
            Some(_) => uninterrupted(|| every.lock_shared()),
            None => uninterrupted(|| every.lock()),
        }
        .with_context(locking)?;
        Ok(Self {
            folder: folder.to_owned(),
            name,
            _account: account,
            _every: every,
        })
    }

    fn record(&self) -> PathBuf {
        self.folder.join(format!("{}.{RECORD}", self.name))
    }

    /// Waits until each gh an ended agent left answering about the same accounts has
    /// finished, unless the caller has `gone` first.
    fn wait_for_left(&self, gone: &AtomicBool) {
        let records = if self.name == EVERY {
            fs::read_dir(&self.folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension() == Some(OsStr::new(RECORD)))
                .collect()
        } else {
            vec![self.record(), self.folder.join(format!("{EVERY}.{RECORD}"))]
        };
        for record in records {
            let left = fs::read(&record)
                .ok()
                .and_then(|json| serde_json::from_slice::<InstanceProcess>(&json).ok());
            while left.is_some_and(still_runs) {
                if gone.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(LEFT_POLL);
            }
            let _ = fs::remove_file(record);
        }
    }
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

fn uninterrupted(mut lock: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    loop {
        match lock() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Whether `recorded` still runs: a process with its ID that started when it did.
fn still_runs(recorded: InstanceProcess) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(recorded.pid);
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    system
        .process(pid)
        .filter(|process| crate::evidence::process_is_live(process))
        // Start times are in whole seconds, which the system may round either way.
        .is_some_and(|process| process.start_time().abs_diff(recorded.started) <= 1)
}

/// A call to gh its caller waits for. Dropping it stops the wait, not gh.
pub(super) struct Asked(Arc<AtomicBool>);

impl Drop for Asked {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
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
    let gone = Arc::new(AtomicBool::new(false));
    let asked = Asked(gone.clone());
    std::thread::Builder::new()
        .name("gh-sign-in".to_owned())
        .spawn(move || {
            let said = match Held::take(&folder, &renews) {
                Ok(held) => {
                    held.wait_for_left(&gone);
                    if gone.load(Ordering::Acquire) {
                        return;
                    }
                    run(command, &held)
                }
                Err(e) => Err(e),
            };
            done(said);
        })?;
    Ok(asked)
}

fn run(mut command: Command, held: &Held) -> Result<Said> {
    command
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // gh's own sign-in, not a token from this environment.
    for var in INHERITED_CREDENTIAL_VARS {
        command.env_remove(var);
    }
    // Its own process group: Ctrl+C that ends the agent doesn't stop a renewal halfway.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let running = format!(
        "running the GitHub CLI ({})",
        command.get_program().display()
    );
    let child = command.spawn().with_context(|| running.clone())?;
    let record = held.record();
    if let Some(process) = InstanceProcess::of(child.id()) {
        let _ = File::create_new(&record).map(|file| serde_json::to_writer(file, &process));
    }
    let out = child.wait_with_output();
    let _ = fs::remove_file(&record);
    let out = out.context(running)?;
    Ok(Said {
        status: out.status,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}
