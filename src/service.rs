//! An owner's per-user sign-in entry and the profile it supervises.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::Profile;
use crate::store::{FileLock, write_atomic_private};
use crate::upgrade::Version;

mod scheduler;
mod supervisor;
#[cfg(windows)]
pub(crate) mod windows;

pub use supervisor::{Retry, run};

pub const SERVICE_ENV: &str = "PROOFKIN_SERVICE";
/// Set by a service that puts the last version back when a new one doesn't start (#4743). One
/// that an older Proofkin started keeps running through upgrades, and doesn't.
const GOES_BACK_ENV: &str = "PROOFKIN_SERVICE_GOES_BACK";
pub const RESTART_EXIT: u8 = 75;
const SETTINGS_FILE: &str = "service.json";

pub fn running_under_service() -> bool {
    std::env::var(SERVICE_ENV).is_ok_and(|value| value == "1")
}

/// Tells the agent that `command` starts what runs it.
fn mark(command: &mut tokio::process::Command) {
    for name in [SERVICE_ENV, GOES_BACK_ENV] {
        tokio::process::Command::env(command, name, "1");
    }
}

/// Refuses to deploy a release under a service that couldn't go back from it.
pub(crate) fn ensure_goes_back(profile: &Profile) -> Result<()> {
    goes_back(profile, |name| {
        std::env::var_os(name).is_some_and(|value| value == "1")
    })
}

fn goes_back(profile: &Profile, set: impl Fn(&str) -> bool) -> Result<()> {
    if !set(SERVICE_ENV) || set(GOES_BACK_ENV) {
        return Ok(());
    }
    let settings = read_settings(&settings_path(profile))?;
    let args = settings.map_or_else(Vec::new, |settings| settings.args);
    bail!(
        "the sign-in service that runs the boss was started by an older Proofkin, which can't put \
         the last version back if the new one doesn't start: run `{}`, then turn automatic \
         releases off and on",
        reinstall_command(&profile.name, &args)
    )
}

#[derive(Debug, Deserialize, Serialize)]
struct Settings {
    args: Vec<String>,
    working_dir: PathBuf,
    #[serde(default)]
    path: Option<OsString>,
}

fn settings_path(profile: &Profile) -> PathBuf {
    profile.dir.join(SETTINGS_FILE)
}

pub(crate) fn configured(profile: &Profile) -> bool {
    settings_path(profile).is_file()
}

/// Whether `profile`'s agent runs as its sign-in service: the service is installed and its
/// supervisor is running, without asking the system's scheduler.
pub fn supervised(profile: &Profile) -> Result<bool> {
    Ok(configured(profile) && is_supervising(profile)?)
}

fn read_settings(path: &Path) -> Result<Option<Settings>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", path.display()))?,
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
    }
}

pub fn profile_args(name: &str) -> Vec<String> {
    if name.starts_with('-') {
        vec![format!("--profile={name}")]
    } else {
        vec!["--profile".into(), name.into()]
    }
}

pub fn reinstall_command(name: &str, args: &[String]) -> String {
    let mut command = "proofkin service install".to_owned();
    let profile = profile_args(name);
    let separator = (!args.is_empty()).then_some("--");
    for word in profile
        .iter()
        .map(String::as_str)
        .chain(separator)
        .chain(args.iter().map(String::as_str))
    {
        command.push(' ');
        let quote = word.is_empty() || word.contains(char::is_whitespace);
        if quote {
            command.push('"');
        }
        command.push_str(word);
        if quote {
            command.push('"');
        }
    }
    command
}

pub struct Status {
    pub installed: bool,
    pub args: Option<Vec<String>>,
    pub running: bool,
    pub opens_window: bool,
}

pub fn install(profile: &Profile, args: Vec<String>) -> Result<()> {
    check_identity(profile)?;
    let exe = std::env::current_exe().context("finding the installed Proofkin executable")?;
    let working_dir = std::env::current_dir().context("finding the agent's working folder")?;
    let settings = Settings {
        args,
        working_dir,
        path: std::env::var_os("PATH"),
    };
    scheduler::Scheduler::current()?.install(profile, &exe, settings)
}

pub fn status(profile: &Profile) -> Result<Status> {
    scheduler::Scheduler::current()?.status(profile)
}

/// The Proofkin home the service starts `profile`'s agent with (`PROOFKIN_HOME`): the folder
/// its profiles folder is in.
fn agent_home(profile: &Profile) -> Result<PathBuf> {
    let dir = std::path::absolute(&profile.dir)?;
    dir.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .context("finding the Proofkin home")
}

/// Refuses a service that would start `profile`'s agent under another endpoint id than
/// `proofkin peers id` gives here. It looks for the service's key without making one.
pub fn check_identity(profile: &Profile) -> Result<()> {
    ensure!(
        profile.exists()?,
        "profile '{}' does not exist",
        profile.name
    );
    let id = profile.identity()?.public();
    let home = agent_home(profile)?;
    let service = match profile.identity_in_home(&home)? {
        Some(key) if key.public() == id => return Ok(()),
        Some(key) => format!("as {}", key.public()),
        None => "under a new identity".to_owned(),
    };
    bail!(
        "not installed: the service would start profile '{0}' {service}, not as {id}, the \
         endpoint id `proofkin peers id --profile {0}` gives. It runs the agent with \
         PROOFKIN_HOME={1}, where the profile's key isn't the same",
        profile.name,
        home.display(),
    )
}

pub fn uninstall(profile: &Profile) -> Result<()> {
    scheduler::Scheduler::current()?.uninstall(profile)
}

fn supervisor_lock_path(profile: &Profile) -> PathBuf {
    profile.dir.join("service-run.lock")
}

fn lock_supervisor(profile: &Profile) -> Result<Option<File>> {
    let path = supervisor_lock_path(profile);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error).context("locking the service supervisor"),
    }
}

fn is_supervising(profile: &Profile) -> Result<bool> {
    let path = supervisor_lock_path(profile);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("opening {}", path.display())),
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error).context("checking the service supervisor"),
    }
}

fn restart_path(profile: &Profile) -> PathBuf {
    profile.dir.join("service-restart")
}

/// A local --upgrade writes this after replacing the executable if a supervisor is running.
/// Asking for a version lets a replacement ignore an old request.
pub(crate) fn request_restart(profile: &Profile, version: Version) -> Result<bool> {
    if !configured(profile) {
        return Ok(false);
    }
    let _lock = FileLock::acquire(&settings_path(profile))?;
    if !configured(profile) || !is_supervising(profile)? {
        return Ok(false);
    }
    write_atomic_private(&restart_path(profile), version.to_string().as_bytes())?;
    Ok(true)
}

pub(crate) fn restart_requested(profile: &Profile, supervised: bool) -> Result<bool> {
    // A copy started by hand may hand off to the waiting supervisor, but must
    // not exit on its own if nothing would start the replacement.
    Ok(restart_path(profile).try_exists()? && (supervised || is_supervising(profile)?))
}

/// The release a restart request asks for, as written, if one waits (see [`request_restart`]).
pub(crate) fn requested_restart(profile: &Profile) -> Result<Option<String>> {
    let path = restart_path(profile);
    match fs::read_to_string(&path) {
        Ok(requested) => Ok(Some(requested)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

pub(crate) fn take_restart_request(profile: &Profile, current: &str) -> Result<bool> {
    let path = restart_path(profile);
    let _lock = FileLock::acquire(&settings_path(profile))?;
    match fs::read_to_string(&path) {
        Ok(requested) => {
            remove(&path)?;
            let version: Version = requested
                .parse()
                .context("reading the service restart request")?;
            ensure!(
                configured(profile),
                "the sign-in service is no longer installed"
            );
            Ok(version.to_string() != current)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reinstall_command_keeps_the_saved_start_arguments() {
        assert_eq!(
            reinstall_command("worker", &[]),
            "proofkin service install --profile worker"
        );
        let args = ["--ui".into(), "--name".into(), "my agent".into()];
        assert_eq!(
            reinstall_command("worker", &args),
            r#"proofkin service install --profile worker -- --ui --name "my agent""#
        );
        assert_eq!(
            reinstall_command("worker", &[String::new()]),
            r#"proofkin service install --profile worker -- """#
        );
        assert_eq!(
            reinstall_command("-x", &[]),
            "proofkin service install --profile=-x"
        );
    }

    #[test]
    fn a_service_started_before_it_could_go_back_deploys_no_release() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        fs::create_dir_all(&profile.dir).unwrap();
        fs::write(
            settings_path(&profile),
            br#"{"args": ["--ui"], "working_dir": "."}"#,
        )
        .unwrap();
        let mut command = tokio::process::Command::new("proofkin");
        mark(&mut command);
        let marked = |name: &str| {
            let mut set = command.as_std().get_envs();
            set.any(|(key, value)| key == name && value.is_some_and(|value| value == "1"))
        };
        assert!(marked(SERVICE_ENV));
        goes_back(&profile, marked).unwrap();
        goes_back(&profile, |_| false).unwrap();
        let why = goes_back(&profile, |name| name == SERVICE_ENV).unwrap_err();
        let install = "`proofkin service install --profile boss -- --ui`";
        assert!(why.to_string().contains(install), "{why}");
    }

    #[test]
    fn legacy_service_settings_read_without_a_saved_path() {
        let settings: Settings =
            serde_json::from_str(r#"{"args": ["--ui"], "working_dir": "."}"#).unwrap();
        assert!(settings.path.is_none());
    }

    #[test]
    fn service_settings_alone_do_not_make_a_listed_profile() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "unlisted").unwrap();
        fs::create_dir_all(&profile.dir).unwrap();
        fs::write(
            settings_path(&profile),
            br#"{"args": [], "working_dir": "."}"#,
        )
        .unwrap();
        assert!(Profile::list_in(root.path()).is_empty());
    }
}
