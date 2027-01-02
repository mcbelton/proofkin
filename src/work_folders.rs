//! Where a profile's checks build, and what that costs them on the OS they run on (issue
//! #2268). A worker's checks build and test in its worktrees (`~/.proofkin-worktrees/<profile>`,
//! each with its build caches), its clones of linked repositories (`~/.proofkin-repos/<profile>`)
//! and the toolchains' caches (`CARGO_HOME`, `RUSTUP_HOME`, and other ecosystems' package caches
//! that exist here): its work folders ([`work_folders`]). `proofkin doctor` checks them for the
//! OS it runs on ([`check`]), and says what each problem costs and how to fix it:
//!
//! - Windows: a work folder on a volume that isn't a Dev Drive while Dev Drives are allowed
//!   (`fsutil devdrv query`, for the machine and for the folder's volume): Defender scans every
//!   file a build writes there in line with the write, and on a Dev Drive in performance mode,
//!   after it. With Defender's share of the processors (MsMpEng, MsSense, MpDlpService and
//!   SenseNdr) during the profile's last checks.
//! - WSL: a work folder under `/mnt/`, on Windows' file system, which WSL reaches over 9P.
//! - macOS: a work folder that Spotlight indexes (`mdutil -s`) or Time Machine backs up
//!   (`tmutil`).
//! - Linux: an endpoint agent's share of the processors (such as Defender for Endpoint's
//!   `wdavdaemon`) during the profile's last checks.
//!
//! The fix for most is `proofkin setup work-drive --profile P`, which moves the work folders or
//! excludes them; Proofkin never changes antivirus settings, which are each organization's
//! security decision. What antivirus used while checks ran is measured as they run (see
//! [`antivirus`]). The decisions here run on every OS: the OS's own facts (its environment,
//! links, volumes, tools and process list) come through [`OsFacts`], which tests fake, so no
//! test runs an OS tool.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::setup::ToolError;

pub mod antivirus;
mod system;

pub use system::SystemFacts;

use antivirus::Share;

/// The OS a profile's checks run on, as far as its work folders go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    /// Linux in Windows Subsystem for Linux, beside the Windows that hosts it.
    Wsl,
    MacOs,
    Linux,
    Other,
}

impl Os {
    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Wsl => "WSL",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Other => "this OS",
        }
    }
}

/// The volume that holds a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Its root or mount point: `C:\`, `/System/Volumes/Data`.
    pub root: PathBuf,
    /// Its file system, such as `NTFS`, `ReFS` or `apfs`, where known.
    pub file_system: Option<String>,
    /// On Windows its own name, `\\?\Volume{…}\`, which it keeps whatever its letter, where
    /// known.
    pub id: Option<String>,
}

/// How much processor time a running process has used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessTime {
    pub pid: u32,
    /// Its name as the list of names asked for has it (see [`matching`]).
    pub name: String,
    /// User and kernel time, in milliseconds.
    pub cpu_ms: u64,
}

/// The OS's own facts, each one thin call: the program reads the machine it runs on
/// ([`SystemFacts`]); tests fake each OS's facts, so they pass on any runner and run no tool.
pub trait OsFacts {
    /// The OS this runs on.
    fn os(&self) -> Os;
    /// An environment variable, unless unset or blank.
    fn var(&self, name: &str) -> Option<String>;
    /// Where `path` is with its links (junctions, symbolic links) followed, if it exists.
    fn real_path(&self, path: &Path) -> Option<PathBuf>;
    /// The volume that holds `path`, which exists.
    fn volume(&self, path: &Path) -> Option<Volume>;
    /// The Windows folder, as Windows itself says, not the environment; none elsewhere.
    fn windows_folder(&self) -> Option<PathBuf>;
    /// Runs `program` (fsutil, mdutil or tmutil) with `args`: what it printed, or why it
    /// couldn't run or failed.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, ToolError>;
    /// The machine's logical processors.
    fn processors(&self) -> Option<u32>;
    /// The processor time of each running process named among `names`.
    fn process_times(&self, names: &[&str]) -> Vec<ProcessTime>;
}

/// A folder where a profile's checks build, or keep what builds use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkFolder {
    /// What it is: `the worktrees`, `the clones`, `CARGO_HOME`, `the npm cache`…
    pub what: String,
    pub path: PathBuf,
}

/// A profile's work folders: its worktrees in `worktrees`, its clones in `clones`, and the
/// toolchains' caches that exist here, where their environment variables or defaults put them.
pub fn work_folders(facts: &dyn OsFacts, worktrees: &Path, clones: &Path) -> Vec<WorkFolder> {
    let mut folders = vec![
        WorkFolder {
            what: "the worktrees".to_owned(),
            path: worktrees.to_path_buf(),
        },
        WorkFolder {
            what: "the clones".to_owned(),
            path: clones.to_path_buf(),
        },
    ];
    for (what, path) in caches(facts) {
        if facts.real_path(&path).is_some() && !folders.iter().any(|f| f.path == path) {
            folders.push(WorkFolder {
                what: what.to_owned(),
                path,
            });
        }
    }
    folders
}

/// Where each toolchain keeps its cache on this OS: its variable, else its default.
fn caches(facts: &dyn OsFacts) -> Vec<(&'static str, PathBuf)> {
    let os = facts.os();
    let windows = os == Os::Windows;
    let var = |name: &str| facts.var(name).map(PathBuf::from);
    let home = var(if windows { "USERPROFILE" } else { "HOME" });
    let under = |base: &Option<PathBuf>, parts: &[&str]| {
        base.as_deref().map(|base| joined(os, base, parts))
    };
    let local = if windows { var("LOCALAPPDATA") } else { None };
    let xdg_cache = var("XDG_CACHE_HOME").or_else(|| under(&home, &[".cache"]));
    // Where caches go by default: %LOCALAPPDATA%, ~/Library/Caches or $XDG_CACHE_HOME.
    let user_cache = match os {
        Os::Windows => local.clone(),
        Os::MacOs => under(&home, &["Library", "Caches"]),
        _ => xdg_cache.clone(),
    };
    let user_data = match os {
        Os::Windows => local.clone(),
        Os::MacOs => under(&home, &["Library"]),
        _ => var("XDG_DATA_HOME").or_else(|| under(&home, &[".local", "share"])),
    };
    // GOPATH may list several folders: modules go to the first.
    let gopath = facts
        .var("GOPATH")
        .and_then(|paths| {
            let first = paths.split(if windows { ';' } else { ':' }).next()?.trim();
            (!first.is_empty()).then(|| PathBuf::from(first))
        })
        .or_else(|| under(&home, &["go"]));
    let npm = var("npm_config_cache").or_else(|| var("NPM_CONFIG_CACHE"));
    [
        (
            "CARGO_HOME",
            var("CARGO_HOME").or_else(|| under(&home, &[".cargo"])),
        ),
        (
            "RUSTUP_HOME",
            var("RUSTUP_HOME").or_else(|| under(&home, &[".rustup"])),
        ),
        (
            "the npm cache",
            npm.or_else(|| match windows {
                true => under(&local, &["npm-cache"]),
                false => under(&home, &[".npm"]),
            }),
        ),
        ("the pnpm store", under(&user_data, &["pnpm", "store"])),
        (
            "the Yarn cache",
            var("YARN_CACHE_FOLDER").or_else(|| match os {
                Os::Windows => under(&local, &["Yarn", "Cache"]),
                Os::MacOs => under(&user_cache, &["Yarn"]),
                _ => under(&user_cache, &["yarn"]),
            }),
        ),
        (
            "the pip cache",
            var("PIP_CACHE_DIR").or_else(|| match windows {
                true => under(&local, &["pip", "Cache"]),
                false => under(&user_cache, &["pip"]),
            }),
        ),
        (
            "the uv cache",
            var("UV_CACHE_DIR").or_else(|| match windows {
                true => under(&local, &["uv", "cache"]),
                false => under(&xdg_cache, &["uv"]),
            }),
        ),
        (
            "the Go module cache",
            var("GOMODCACHE").or_else(|| under(&gopath, &["pkg", "mod"])),
        ),
        (
            "the Go build cache",
            var("GOCACHE").or_else(|| under(&user_cache, &["go-build"])),
        ),
        (
            "the NuGet packages",
            var("NUGET_PACKAGES").or_else(|| under(&home, &[".nuget", "packages"])),
        ),
        ("the Maven repository", under(&home, &[".m2", "repository"])),
        (
            "Gradle's home",
            var("GRADLE_USER_HOME").or_else(|| under(&home, &[".gradle"])),
        ),
    ]
    .into_iter()
    .filter_map(|(what, path)| Some((what, path?)))
    .collect()
}

/// `base` with `parts` added, by `os`'s path rules, so a faked OS's paths read as its own on
/// any runner.
pub(crate) fn joined(os: Os, base: &Path, parts: &[&str]) -> PathBuf {
    let separator = if os == Os::Windows { '\\' } else { '/' };
    let mut text = base.to_string_lossy().into_owned();
    for part in parts {
        if !text.ends_with(['\\', '/']) {
            text.push(separator);
        }
        text.push_str(part);
    }
    PathBuf::from(text)
}

/// `path` without Windows' `\\?\` prefix, which canonical paths have: `\\?\C:\x` is `C:\x`,
/// and `\\?\UNC\host\share` is `\\host\share`.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Whether a finding is a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Miss,
    /// Neither: what doctor couldn't tell, or what Proofkin can't change.
    Note,
}

/// What doctor found of a profile's work folders: a problem with what it costs and how to fix
/// it, what is as it should be, or a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub status: Status,
    /// The line's name: `dev drive`, `antivirus`, `wsl file system`, `spotlight`…
    pub what: &'static str,
    pub detail: String,
}

impl Finding {
    fn ok(what: &'static str, detail: String) -> Self {
        Self {
            status: Status::Ok,
            what,
            detail,
        }
    }

    fn miss(what: &'static str, detail: String) -> Self {
        Self {
            status: Status::Miss,
            what,
            detail,
        }
    }

    fn note(what: &'static str, detail: String) -> Self {
        Self {
            status: Status::Note,
            what,
            detail,
        }
    }

    /// Doctor's line for it: `  MISS dev drive              C: isn't a Dev Drive…`.
    pub fn line(&self) -> String {
        let mark = match self.status {
            Status::Ok => "OK  ",
            Status::Miss => "MISS",
            Status::Note => "NOTE",
        };
        format!("  {mark} {:<22} {}", self.what, self.detail)
    }
}

const DEV_DRIVE: &str = "dev drive";
const ANTIVIRUS: &str = "antivirus";
const WSL: &str = "wsl file system";
const SPOTLIGHT: &str = "spotlight";
const TIME_MACHINE: &str = "time machine";

/// A share of the processors at or above this, in percent, costs the checks enough to fix.
pub const HEAVY_PERCENT: u32 = 10;

/// What doctor finds of `profile`'s work `folders` on the OS `facts` tell of: each problem
/// with what it costs and how to fix it, and what is as it should be. `antivirus` is what
/// antivirus used of the processors during the profile's last checks, if they were measured
/// (see [`antivirus::last_checks`]).
pub fn check(
    facts: &dyn OsFacts,
    profile: &str,
    folders: &[WorkFolder],
    antivirus: Option<&Share>,
) -> Vec<Finding> {
    match facts.os() {
        Os::Windows => windows(facts, profile, folders, antivirus),
        Os::Wsl => vec![
            wsl(facts, profile, folders),
            endpoint_agent(folders, antivirus),
        ],
        Os::MacOs => macos(facts, profile, folders),
        Os::Linux => vec![endpoint_agent(folders, antivirus)],
        Os::Other => vec![Finding::note(
            "work folders",
            "Proofkin has no checks of where work folders are on this OS".to_owned(),
        )],
    }
}

fn setup(profile: &str) -> String {
    format!("proofkin setup work-drive --profile {profile}")
}

/// `a`, `a and b`, `a, b and c`.
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What a tool said, on one line: its lines that aren't blank, at most 200 characters.
fn said_text(text: &str) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match joined.char_indices().nth(200) {
        Some((cut, _)) => format!("{}…", &joined[..cut]),
        None => joined,
    }
}

/// What a tool printed, whether it succeeded or not.
fn output(said: Result<String, ToolError>, program: &str) -> String {
    match said {
        Ok(text) | Err(ToolError::Failed(text)) => text,
        Err(ToolError::Missing) => format!("{program} isn't on PATH"),
    }
}

/// Where a folder is: its path with links followed and, for a folder not made yet, the
/// nearest folder above it that exists, where it will be made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    path: PathBuf,
    existing: PathBuf,
}

fn locate(facts: &dyn OsFacts, path: &Path) -> Place {
    let os = facts.os();
    if let Some(real) = facts.real_path(path) {
        return Place {
            path: real.clone(),
            existing: real,
        };
    }
    let text = path.to_string_lossy();
    for parent in parents(os, path) {
        let Some(real) = facts.real_path(&parent) else {
            continue;
        };
        let below: Vec<&str> = text
            .get(parent.as_os_str().len()..)
            .unwrap_or_default()
            .split(separators(os))
            .filter(|part| !part.is_empty())
            .collect();
        return Place {
            path: joined(os, &real, &below),
            existing: real,
        };
    }
    Place {
        path: path.to_path_buf(),
        existing: path.to_path_buf(),
    }
}

/// What separates the folders of a path on `os`: either slash on Windows.
fn separators(os: Os) -> &'static [char] {
    match os {
        Os::Windows => &['\\', '/'],
        _ => &['/'],
    }
}

/// The folders above `path`, nearest first, each a beginning of its text, as `os` splits
/// paths: on Windows at either slash, down to a drive's root (`C:\`).
fn parents(os: Os, path: &Path) -> Vec<PathBuf> {
    if os != Os::Windows {
        return path
            .ancestors()
            .skip(1)
            .filter(|above| !above.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .collect();
    }
    let text = path.to_string_lossy();
    let mut found = Vec::new();
    let mut rest = text.trim_end_matches(separators(os));
    while let Some(cut) = rest.rfind(separators(os)) {
        let parent = &rest[..cut];
        if parent.is_empty() || parent.ends_with(separators(os)) {
            break;
        }
        if parent.len() == 2 && parent.ends_with(':') {
            found.push(PathBuf::from(&rest[..=cut]));
            break;
        }
        found.push(PathBuf::from(parent));
        rest = parent;
    }
    found
}

/// Whether two paths name the same place on `os`: in any case and with either slash on
/// Windows.
fn same_path(os: Os, a: &Path, b: &Path) -> bool {
    match os {
        Os::Windows => {
            let text = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
            text(a) == text(b)
        }
        _ => a == b,
    }
}

impl WorkFolder {
    /// `the worktrees (C:\Users\me\.proofkin-worktrees\p)`, with where a link leads, and
    /// whether it isn't made yet.
    fn describe(&self, os: Os, place: &Place) -> String {
        let mut text = format!("{} ({}", self.what, self.path.display());
        if !same_path(os, &place.path, &self.path) {
            text += &format!(" → {}", place.path.display());
        }
        if place.existing != place.path {
            text += ", not made yet";
        }
        text + ")"
    }

    /// `the worktrees (C:\Users\me\.proofkin-worktrees\p)`, as configured.
    fn named(&self) -> String {
        format!("{} ({})", self.what, self.path.display())
    }
}

/// `the profile's last 10 checks`.
fn last_checks(checks: usize) -> String {
    match checks {
        1 => "the profile's last check".to_owned(),
        n => format!("the profile's last {n} checks"),
    }
}

/// `Defender used 51% of the processors (8.1 of 16, on average) during the profile's last 10
/// checks, while the checks themselves used 0.8: MsMpEng 6.8, MsSense 0.9`.
fn used_text(who: &str, share: &Share) -> String {
    let mut text = format!(
        "{who} used {}% of the processors ({:.1} of {}, on average) during {}",
        share.percent(),
        share.busy(),
        share.processors,
        last_checks(share.checks)
    );
    if let Some(own) = share.checks_busy() {
        text += &format!(", while the checks themselves used {own:.1}");
    }
    text + ": " + &share.by_process()
}

/// Whether this machine allows Dev Drives, as `fsutil devdrv query` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Allowed {
    Yes,
    /// No, in fsutil's words.
    No(String),
    /// This Windows has no Dev Drives: fsutil doesn't know the command.
    Unsupported,
    /// Couldn't tell: what fsutil said.
    Unknown(String),
}

/// Reads `fsutil devdrv query`: `Developer volumes are enabled.`, or disabled (by group policy
/// or not); a Windows without Dev Drives doesn't know the command.
pub(crate) fn dev_drives_allowed(said: Result<String, ToolError>) -> Allowed {
    let text = output(said, "fsutil");
    for line in text.lines().map(str::trim) {
        let lower = line.to_ascii_lowercase();
        if !lower.starts_with("developer volumes are") {
            continue;
        }
        if lower.contains("not enabled") || lower.contains("disabled") {
            return Allowed::No(line.to_owned());
        }
        if lower.contains("enabled") {
            return Allowed::Yes;
        }
    }
    if text.to_ascii_lowercase().contains("invalid parameter") {
        return Allowed::Unsupported;
    }
    Allowed::Unknown(said_text(&text))
}

/// Whether a volume is a Dev Drive.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DevDrive {
    /// A trusted one, which Defender scans in performance mode.
    Trusted,
    /// One Windows doesn't trust, which Defender scans as any other volume.
    Untrusted,
    No,
    /// Couldn't tell: what fsutil said.
    Unknown(String),
}

/// Reads `fsutil devdrv query <volume>`'s first line: `This is a trusted developer volume.`, or
/// one that isn't trusted, or not a developer volume.
fn volume_state(text: &str) -> Option<DevDrive> {
    let line = text
        .lines()
        .map(|line| line.trim().to_ascii_lowercase())
        .find(|line| line.starts_with("this is"))?;
    if !line.contains("developer volume") {
        return None;
    }
    Some(if line.contains("not a developer volume") {
        DevDrive::No
    } else if line.contains("untrusted") || line.contains("not trusted") || line.contains("not a") {
        DevDrive::Untrusted
    } else if line.contains("trusted") {
        DevDrive::Trusted
    } else {
        DevDrive::Untrusted
    })
}

/// Whether `volume`, named `name` (`D:`), is a Dev Drive, as fsutil says; a volume of another
/// file system than ReFS isn't one, whatever fsutil says or couldn't (it needs an elevated
/// prompt to open a volume on some machines).
fn dev_drive(facts: &dyn OsFacts, name: &str, volume: &Volume) -> DevDrive {
    let said = output(facts.run("fsutil", &["devdrv", "query", name]), "fsutil");
    let refs = volume
        .file_system
        .as_deref()
        .map(|fs| fs.eq_ignore_ascii_case("ReFS"));
    match (refs, volume_state(&said)) {
        (Some(false), _) => DevDrive::No,
        (_, Some(state)) => state,
        (_, None) => DevDrive::Unknown(said_text(&said)),
    }
}

/// How people and fsutil name a volume: `D:` for a drive's root, else its mount point.
fn volume_name(root: &Path) -> String {
    let text = root.to_string_lossy();
    match text.trim_end_matches(['\\', '/']) {
        "" => text.into_owned(),
        trimmed => trimmed.to_owned(),
    }
}

/// The folders by the volume that holds them, in the order met: its name, whether it is a Dev
/// Drive, and the folders.
fn by_volume(facts: &dyn OsFacts, folders: &[WorkFolder]) -> Vec<(String, DevDrive, Vec<String>)> {
    let mut volumes: Vec<(String, DevDrive, Vec<String>)> = Vec::new();
    for folder in folders {
        let place = locate(facts, &folder.path);
        let described = folder.describe(Os::Windows, &place);
        let Some(volume) = facts.volume(&place.existing) else {
            let why = "Windows didn't say which volume holds it".to_owned();
            let name = place.existing.display().to_string();
            volumes.push((name, DevDrive::Unknown(why), vec![described]));
            continue;
        };
        let name = volume_name(&volume.root);
        match volumes.iter_mut().find(|(known, ..)| *known == name) {
            Some((.., held)) => held.push(described),
            None => {
                let state = dev_drive(facts, &name, &volume);
                volumes.push((name, state, vec![described]));
            }
        }
    }
    volumes
}

/// The Defender processes whose processor time counts on Windows.
const WINDOWS_NAMES: &str = "MsMpEng, MsSense, MpDlpService and SenseNdr";

fn windows(
    facts: &dyn OsFacts,
    profile: &str,
    folders: &[WorkFolder],
    antivirus: Option<&Share>,
) -> Vec<Finding> {
    let mut found = Vec::new();
    let allowed = dev_drives_allowed(facts.run("fsutil", &["devdrv", "query"]));
    let mut all_trusted = false;
    match &allowed {
        Allowed::Yes => {
            let cost = antivirus
                .filter(|share| share.seen())
                .map(|share| {
                    format!(
                        " (Defender used {}% of the processors during {})",
                        share.percent(),
                        last_checks(share.checks)
                    )
                })
                .unwrap_or_default();
            let volumes = by_volume(facts, folders);
            all_trusted = volumes
                .iter()
                .all(|(_, state, _)| *state == DevDrive::Trusted);
            for (name, state, held) in volumes {
                let held = listed(&held);
                found.push(match state {
                    DevDrive::Trusted => Finding::ok(
                        DEV_DRIVE,
                        format!(
                            "{name} is a Dev Drive, which Defender scans in performance mode, \
                             after each write: it holds {held}"
                        ),
                    ),
                    DevDrive::No => Finding::miss(
                        DEV_DRIVE,
                        format!(
                            "{name} isn't a Dev Drive, and holds {held}: Defender scans every \
                             file their builds write there in line with the write, which slows \
                             the checks and takes processors from them{cost}. Dev Drives are \
                             allowed here, and Defender scans them in performance mode, after \
                             the write. Fix: {}",
                            setup(profile)
                        ),
                    ),
                    DevDrive::Untrusted => Finding::miss(
                        DEV_DRIVE,
                        format!(
                            "{name} is a Dev Drive that Windows doesn't trust, so Defender scans \
                             every file builds write there in line with the write, as on any \
                             other volume{cost}: it holds {held}. Fix: {}, or from an elevated \
                             prompt: fsutil devdrv trust {name}",
                            setup(profile)
                        ),
                    ),
                    DevDrive::Unknown(said) => {
                        let elevated = if said.to_ascii_lowercase().contains("denied") {
                            format!(
                                "; run proofkin doctor --profile {profile} from an elevated \
                                 prompt to tell"
                            )
                        } else {
                            String::new()
                        };
                        Finding::note(
                            DEV_DRIVE,
                            format!(
                                "couldn't tell whether {name}, which holds {held}, is a Dev \
                                 Drive: fsutil devdrv query {name} said {said:?}{elevated}"
                            ),
                        )
                    }
                });
            }
        }
        Allowed::No(said) => found.push(Finding::note(
            DEV_DRIVE,
            format!(
                "Dev Drives aren't allowed on this machine ({said}), so the work folders can't \
                 move to one"
            ),
        )),
        Allowed::Unsupported => found.push(Finding::note(
            DEV_DRIVE,
            "this Windows has no Dev Drives (they came with Windows 11 22H2), so the work \
             folders can't move to one"
                .to_owned(),
        )),
        Allowed::Unknown(said) => found.push(Finding::note(
            DEV_DRIVE,
            format!(
                "couldn't tell whether this machine allows Dev Drives: fsutil devdrv query said \
                 {said:?}"
            ),
        )),
    }
    found.push(defender(profile, antivirus, &allowed, all_trusted));
    found
}

/// Defender's share of the processors during the profile's last checks, and how to lower it.
fn defender(profile: &str, share: Option<&Share>, allowed: &Allowed, all_trusted: bool) -> Finding {
    let Some(share) = share else {
        return Finding::note(
            ANTIVIRUS,
            format!(
                "not measured yet: Proofkin measures Defender's share of the processors \
                 ({WINDOWS_NAMES}) while the profile's checks run, and doctor shows it after them"
            ),
        );
    };
    if !share.seen() {
        return Finding::ok(
            ANTIVIRUS,
            format!(
                "no Defender process ran during {}",
                last_checks(share.checks)
            ),
        );
    }
    let used = used_text("Defender", share);
    if share.percent() < HEAVY_PERCENT {
        return Finding::ok(ANTIVIRUS, used);
    }
    let fix = match allowed {
        Allowed::Yes if all_trusted => "the work folders are on Dev Drives already: what else \
            Defender scans is your organization's security decision, and Proofkin never changes \
            antivirus settings"
            .to_owned(),
        Allowed::Yes => format!(
            "move the work folders to a Dev Drive, which Defender scans in performance mode: {}",
            setup(profile)
        ),
        Allowed::No(_) => format!(
            "Dev Drives aren't allowed on this machine: ask its administrators to allow them, \
             then run {}",
            setup(profile)
        ),
        Allowed::Unsupported => format!(
            "Dev Drives came with Windows 11 22H2: on a newer Windows, run {}",
            setup(profile)
        ),
        Allowed::Unknown(_) => format!(
            "move the work folders to a Dev Drive, if this machine allows them: {}",
            setup(profile)
        ),
    };
    Finding::miss(
        ANTIVIRUS,
        format!(
            "{used}. It scans each file their builds write, which slows the checks and takes \
             processors from them. Fix: {fix}"
        ),
    )
}

/// Whether `path` is under `/mnt/`, where WSL mounts Windows' drives.
fn under_mnt(path: &Path) -> bool {
    let mut parts = path.components();
    parts.next() == Some(Component::RootDir)
        && parts.next() == Some(Component::Normal("mnt".as_ref()))
        && parts.next().is_some()
}

fn wsl(facts: &dyn OsFacts, profile: &str, folders: &[WorkFolder]) -> Finding {
    let on_windows: Vec<String> = folders
        .iter()
        .filter_map(|folder| {
            let place = locate(facts, &folder.path);
            under_mnt(&place.path).then(|| folder.describe(Os::Wsl, &place))
        })
        .collect();
    if on_windows.is_empty() {
        return Finding::ok(
            WSL,
            "the worktrees, clones and toolchain caches are on the distribution's own file \
             system"
                .to_owned(),
        );
    }
    let are = if on_windows.len() == 1 { "is" } else { "are" };
    Finding::miss(
        WSL,
        format!(
            "{} {are} under /mnt/, on Windows' file system, which WSL reaches over 9P: builds \
             there run many times slower than on the distribution's own file system. Fix: {} \
             moves them there",
            listed(&on_windows),
            setup(profile)
        ),
    )
}

/// An endpoint agent's share of the processors during the profile's last checks (Linux).
fn endpoint_agent(folders: &[WorkFolder], share: Option<&Share>) -> Finding {
    let Some(share) = share else {
        return Finding::note(
            ANTIVIRUS,
            "not measured yet: Proofkin measures an endpoint agent's share of the processors \
             (such as Defender for Endpoint's wdavdaemon) while the profile's checks run, and \
             doctor shows it after them"
                .to_owned(),
        );
    };
    if !share.seen() {
        return Finding::ok(
            ANTIVIRUS,
            format!("no endpoint agent ran during {}", last_checks(share.checks)),
        );
    }
    let who = format!("the endpoint agent ({})", share.names().join(", "));
    let used = used_text(&who, share);
    if share.percent() < HEAVY_PERCENT {
        return Finding::ok(ANTIVIRUS, used);
    }
    let places: Vec<String> = folders.iter().map(WorkFolder::named).collect();
    Finding::miss(
        ANTIVIRUS,
        format!(
            "{used}. It scans each file their builds write, which slows the checks and takes \
             processors from them. Fix: what it scans is your organization's security decision, \
             and Proofkin never changes antivirus settings: ask the machine's administrators \
             whether it can leave out {}",
            listed(&places)
        ),
    )
}

/// Whether Spotlight indexes a volume, as `mdutil -s <volume>` says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Indexing {
    On,
    Off,
    /// Couldn't tell: what mdutil said.
    Unknown(String),
}

fn indexing(said: Result<String, ToolError>) -> Indexing {
    let text = output(said, "mdutil");
    let lower = text.to_ascii_lowercase();
    if lower.contains("indexing enabled") {
        Indexing::On
    } else if lower.contains("disabled") {
        Indexing::Off
    } else {
        Indexing::Unknown(said_text(&text))
    }
}

/// Whether Spotlight leaves the folder at `place` out though its volume is indexed: a folder
/// on its path is named `*.noindex`, or one holds a `.metadata_never_index` file.
fn never_indexed(facts: &dyn OsFacts, place: &Place) -> bool {
    let named = place.path.components().any(|part| {
        part.as_os_str()
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".noindex")
    });
    named
        || place
            .existing
            .ancestors()
            .filter(|above| !above.as_os_str().is_empty())
            .any(|above| {
                facts
                    .real_path(&above.join(".metadata_never_index"))
                    .is_some()
            })
}

/// Whether Time Machine backs anything up here, as `tmutil destinationinfo` says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Backups {
    On,
    Off,
    /// Couldn't tell: what tmutil said.
    Unknown(String),
}

fn backups(said: Result<String, ToolError>) -> Backups {
    let text = output(said, "tmutil");
    if text
        .to_ascii_lowercase()
        .contains("no destinations configured")
    {
        return Backups::Off;
    }
    let destination = text.lines().any(|line| {
        line.split_once(':').is_some_and(|(key, _)| {
            matches!(key.trim(), "Name" | "ID" | "Kind" | "Mount Point" | "URL")
        })
    });
    match destination {
        true => Backups::On,
        false => Backups::Unknown(said_text(&text)),
    }
}

/// Whether Time Machine leaves the folder at `place` out of its backups: it, or a folder above
/// it, is excluded (`tmutil isexcluded`). Err: what tmutil said, when it said neither.
fn excluded(facts: &dyn OsFacts, place: &Place) -> Result<bool, String> {
    let paths: Vec<String> = place
        .existing
        .ancestors()
        .filter(|above| above.parent().is_some())
        .map(|above| above.to_string_lossy().into_owned())
        .collect();
    let mut args = vec!["isexcluded"];
    args.extend(paths.iter().map(String::as_str));
    let text = output(facts.run("tmutil", &args), "tmutil");
    let mut answered = false;
    for line in text.lines().map(str::trim_start) {
        if line.starts_with("[Excluded]") {
            return Ok(true);
        }
        answered |= line.starts_with("[Included]");
    }
    match answered {
        true => Ok(false),
        false => Err(said_text(&text)),
    }
}

fn macos(facts: &dyn OsFacts, profile: &str, folders: &[WorkFolder]) -> Vec<Finding> {
    let placed: Vec<(&WorkFolder, Place)> = folders
        .iter()
        .map(|folder| (folder, locate(facts, &folder.path)))
        .collect();
    let mut found = Vec::new();

    let (mut indexed, mut unknown) = (Vec::new(), Vec::new());
    let mut volumes: BTreeMap<PathBuf, Indexing> = BTreeMap::new();
    for (folder, place) in &placed {
        let described = folder.describe(Os::MacOs, place);
        let Some(volume) = facts.volume(&place.existing) else {
            unknown.push(format!(
                "{described}: macOS didn't say which volume holds it"
            ));
            continue;
        };
        let state = volumes
            .entry(volume.root.clone())
            .or_insert_with(|| {
                let root = volume.root.to_string_lossy();
                indexing(facts.run("mdutil", &["-s", &root]))
            })
            .clone();
        match state {
            Indexing::On if !never_indexed(facts, place) => indexed.push(described),
            Indexing::On | Indexing::Off => {}
            Indexing::Unknown(said) => unknown.push(format!(
                "{described}: mdutil -s {} said {said:?}",
                volume.root.display()
            )),
        }
    }
    if !indexed.is_empty() {
        found.push(Finding::miss(
            SPOTLIGHT,
            format!(
                "Spotlight indexes {}: it reads every file their builds write, which takes \
                 processors and disk from the checks. Fix: {} adds Spotlight exclusions for them",
                listed(&indexed),
                setup(profile)
            ),
        ));
    } else if unknown.is_empty() {
        found.push(Finding::ok(
            SPOTLIGHT,
            "Spotlight indexes none of the work folders".to_owned(),
        ));
    }
    for what in unknown {
        found.push(Finding::note(
            SPOTLIGHT,
            format!("couldn't tell whether Spotlight indexes {what}"),
        ));
    }

    match backups(facts.run("tmutil", &["destinationinfo"])) {
        Backups::Off => found.push(Finding::ok(
            TIME_MACHINE,
            "Time Machine has no backup disk here, so it backs up none of the work folders"
                .to_owned(),
        )),
        Backups::Unknown(said) => found.push(Finding::note(
            TIME_MACHINE,
            format!(
                "couldn't tell whether Time Machine backs up the work folders: tmutil \
                 destinationinfo said {said:?}"
            ),
        )),
        Backups::On => {
            let (mut backed_up, mut unknown) = (Vec::new(), Vec::new());
            for (folder, place) in &placed {
                match excluded(facts, place) {
                    Ok(true) => {}
                    Ok(false) => backed_up.push(folder.describe(Os::MacOs, place)),
                    Err(said) => unknown.push(format!(
                        "{}: tmutil isexcluded said {said:?}",
                        folder.describe(Os::MacOs, place)
                    )),
                }
            }
            if !backed_up.is_empty() {
                found.push(Finding::miss(
                    TIME_MACHINE,
                    format!(
                        "Time Machine backs up {}: every backup copies their build output and \
                         caches, which fills the backup disk and takes disk and processors from \
                         the checks while it runs. Fix: {} adds Time Machine exclusions for them",
                        listed(&backed_up),
                        setup(profile)
                    ),
                ));
            } else if unknown.is_empty() {
                found.push(Finding::ok(
                    TIME_MACHINE,
                    "Time Machine backs up none of the work folders".to_owned(),
                ));
            }
            for what in unknown {
                found.push(Finding::note(
                    TIME_MACHINE,
                    format!("couldn't tell whether Time Machine backs up {what}"),
                ));
            }
        }
    }
    found
}

/// Whether the folder at `path` (where its links lead, or for one not made yet, the nearest
/// folder above it) is on a Dev Drive Windows trusts, as fsutil says: what `proofkin setup
/// work-drive` needn't move (see [`crate::work_drive`]).
pub(crate) fn on_trusted_dev_drive(facts: &dyn OsFacts, path: &Path) -> bool {
    trusted_dev_drive(facts, path) == Ok(true)
}

/// [`on_trusted_dev_drive`], or what fsutil or Windows said when they couldn't tell: fsutil
/// can't open a volume without elevation on most machines.
pub(crate) fn trusted_dev_drive(facts: &dyn OsFacts, path: &Path) -> Result<bool, String> {
    let place = locate(facts, path);
    let volume = facts
        .volume(&place.existing)
        .ok_or("Windows didn't say which volume holds it")?;
    let name = volume_name(&volume.root);
    match dev_drive(facts, &name, &volume) {
        DevDrive::Trusted => Ok(true),
        DevDrive::Untrusted | DevDrive::No => Ok(false),
        DevDrive::Unknown(said) => Err(format!("fsutil devdrv query {name} said {said:?}")),
    }
}

/// The volume that holds the folder at `path`, where its links lead, or for one not made yet,
/// the nearest folder above it.
pub(crate) fn volume_of(facts: &dyn OsFacts, path: &Path) -> Option<Volume> {
    facts.volume(&locate(facts, path).existing)
}

/// Whether the folders at `a` and `b`, where their links lead, are one, or one holds the
/// other, as `facts`' OS compares paths (in any case on Windows): nothing can move from one to
/// the other (see [`crate::work_drive`]).
pub(crate) fn overlap(facts: &dyn OsFacts, a: &Path, b: &Path) -> bool {
    let os = facts.os();
    let parts = |path: &Path| -> Vec<String> {
        let text = locate(facts, path).path.to_string_lossy().into_owned();
        text.split(separators(os))
            .filter(|part| !part.is_empty())
            .map(|part| match os {
                Os::Windows => part.to_lowercase(),
                _ => part.to_owned(),
            })
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Whether the folder at `path`, where its links lead, is under WSL's `/mnt/`, on Windows'
/// file system.
pub(crate) fn on_windows_file_system(facts: &dyn OsFacts, path: &Path) -> bool {
    under_mnt(&locate(facts, path).path)
}

/// Whether Spotlight indexes the folder at `path`, as doctor tells (see [`macos`]); none when
/// mdutil didn't say.
pub(crate) fn spotlight_indexes(facts: &dyn OsFacts, path: &Path) -> Option<bool> {
    let place = locate(facts, path);
    let volume = facts.volume(&place.existing)?;
    let root = volume.root.to_string_lossy();
    match indexing(facts.run("mdutil", &["-s", &root])) {
        Indexing::On => Some(!never_indexed(facts, &place)),
        Indexing::Off => Some(false),
        Indexing::Unknown(_) => None,
    }
}

/// Whether Time Machine backs up the folder at `path`, as doctor tells (see [`macos`]); none
/// when tmutil didn't say.
pub(crate) fn time_machine_backs_up(facts: &dyn OsFacts, path: &Path) -> Option<bool> {
    match backups(facts.run("tmutil", &["destinationinfo"])) {
        Backups::Off => Some(false),
        Backups::Unknown(_) => None,
        Backups::On => excluded(facts, &locate(facts, path))
            .ok()
            .map(|excluded| !excluded),
    }
}

/// The name among `names` that a process named `seen` has: its image name without `.exe`, in
/// any case, or a name Linux cut to its first 15 bytes (`/proc/<pid>/stat` has no more).
pub fn matching<'a>(names: &[&'a str], seen: &str) -> Option<&'a str> {
    const LINUX_NAME: usize = 15;
    let seen = match seen.len().checked_sub(4) {
        Some(cut) if seen.is_char_boundary(cut) && seen[cut..].eq_ignore_ascii_case(".exe") => {
            &seen[..cut]
        }
        _ => seen,
    };
    names.iter().copied().find(|name| {
        name.eq_ignore_ascii_case(seen)
            || (seen.len() == LINUX_NAME
                && name.len() > LINUX_NAME
                && name.is_char_boundary(LINUX_NAME)
                && name[..LINUX_NAME].eq_ignore_ascii_case(seen))
    })
}

/// A process's name and processor time in clock ticks, from its `/proc/<pid>/stat`: the name is
/// between the first `(` and the last `)`, and its user and system times are the 14th and 15th
/// fields.
pub fn parse_proc_stat(stat: &str) -> Option<(&str, u64)> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let name = stat.get(open + 1..close)?;
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // The state, the 3rd field, comes first after the name.
    let user: u64 = fields.get(11)?.parse().ok()?;
    let system: u64 = fields.get(12)?.parse().ok()?;
    Some((name, user.saturating_add(system)))
}

/// The processor time of each process named among `names` in the `/proc` tree at `root`,
/// whose clock ticks `ticks` times a second: Linux's process list.
pub fn proc_times(root: &Path, names: &[&str], ticks: u64) -> Vec<ProcessTime> {
    let ticks = ticks.max(1);
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<ProcessTime> = entries
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let (name, used) = parse_proc_stat(&stat)?;
            Some(ProcessTime {
                pid,
                name: matching(names, name)?.to_owned(),
                cpu_ms: used.saturating_mul(1000) / ticks,
            })
        })
        .collect();
    found.sort_by_key(|process| process.pid);
    found
}

/// A fake OS for tests: its environment, folders, links, volumes, tools' answers and process
/// list, all as text with either slash, so any runner fakes any OS.
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;

    use super::*;

    pub(crate) struct Fake {
        os: Os,
        vars: BTreeMap<String, String>,
        /// Folders and files that exist, as their real paths.
        exists: Vec<String>,
        /// Links (junctions, symbolic links): where each leads.
        links: Vec<(String, String)>,
        /// Volumes, by the path prefix they hold.
        volumes: Vec<(String, Volume)>,
        /// Each command's answer, by `program args`.
        answers: BTreeMap<String, Result<String, ToolError>>,
        /// Answers by how a command starts, for those with no answer of their own.
        prefixed: Vec<(String, Result<String, ToolError>)>,
        processors: Option<u32>,
        processes: Mutex<Vec<ProcessTime>>,
        /// The commands run, in order.
        ran: Mutex<Vec<String>>,
    }

    /// With forward slashes, without one at the end, for comparing.
    fn key(path: &str) -> String {
        let text = path.replace('\\', "/");
        match text.trim_end_matches('/') {
            "" => text,
            trimmed => trimmed.to_owned(),
        }
    }

    /// Whether `path` is `prefix` or inside it.
    fn within(path: &str, prefix: &str) -> bool {
        let (path, prefix) = (key(path), key(prefix));
        path == prefix || path.starts_with(&format!("{prefix}/"))
    }

    impl Fake {
        pub(crate) fn new(os: Os) -> Self {
            Self {
                os,
                vars: BTreeMap::new(),
                exists: Vec::new(),
                links: Vec::new(),
                volumes: Vec::new(),
                answers: BTreeMap::new(),
                prefixed: Vec::new(),
                processors: Some(16),
                processes: Mutex::new(Vec::new()),
                ran: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn var(mut self, name: &str, value: &str) -> Self {
            self.vars.insert(name.to_owned(), value.to_owned());
            self
        }

        pub(crate) fn exists(mut self, paths: &[&str]) -> Self {
            self.exists.extend(paths.iter().map(|p| p.to_string()));
            self
        }

        pub(crate) fn link(mut self, from: &str, to: &str) -> Self {
            self.links.push((from.to_owned(), to.to_owned()));
            self
        }

        pub(crate) fn volume(mut self, prefix: &str, root: &str, file_system: &str) -> Self {
            let volume = Volume {
                root: PathBuf::from(root),
                file_system: Some(file_system.to_owned()),
                id: None,
            };
            self.volumes.push((prefix.to_owned(), volume));
            self
        }

        /// Gives the volume added last this ID.
        pub(crate) fn volume_id(mut self, id: &str) -> Self {
            self.volumes.last_mut().unwrap().1.id = Some(id.to_owned());
            self
        }

        pub(crate) fn answer(mut self, command: &str, answer: Result<&str, ToolError>) -> Self {
            self.answers
                .insert(command.to_owned(), answer.map(str::to_owned));
            self
        }

        /// Answers every command that starts with `start` and has no answer of its own.
        pub(crate) fn answer_prefix(
            mut self,
            start: &str,
            answer: Result<&str, ToolError>,
        ) -> Self {
            self.prefixed
                .push((start.to_owned(), answer.map(str::to_owned)));
            self
        }

        pub(crate) fn ran(&self) -> Vec<String> {
            self.ran.lock().unwrap().clone()
        }

        pub(crate) fn set_processes(&self, processes: &[(u32, &str, u64)]) {
            *self.processes.lock().unwrap() = processes
                .iter()
                .map(|(pid, name, cpu_ms)| ProcessTime {
                    pid: *pid,
                    name: name.to_string(),
                    cpu_ms: *cpu_ms,
                })
                .collect();
        }
    }

    impl OsFacts for Fake {
        fn os(&self) -> Os {
            self.os
        }

        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }

        fn real_path(&self, path: &Path) -> Option<PathBuf> {
            let mut text = path.to_string_lossy().into_owned();
            let link = self
                .links
                .iter()
                .filter(|(from, _)| within(&text, from))
                .max_by_key(|(from, _)| key(from).len());
            if let Some((from, to)) = link {
                // Both slashes are a byte: the rest keeps the path's own.
                text = format!("{to}{}", &text[key(from).len()..]);
            }
            let found = self.exists.iter().any(|real| within(real, &text));
            found.then(|| PathBuf::from(text))
        }

        fn volume(&self, path: &Path) -> Option<Volume> {
            let text = path.to_string_lossy();
            self.volumes
                .iter()
                .filter(|(prefix, _)| within(&text, prefix))
                .max_by_key(|(prefix, _)| key(prefix).len())
                .map(|(_, volume)| volume.clone())
        }

        fn windows_folder(&self) -> Option<PathBuf> {
            self.var("SystemRoot").map(PathBuf::from)
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<String, ToolError> {
            let command = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(command.clone());
            let prefixed = || {
                self.prefixed
                    .iter()
                    .find(|(start, _)| command.starts_with(start.as_str()))
                    .map(|(_, answer)| answer)
            };
            match self.answers.get(&command).or_else(prefixed) {
                Some(answer) => answer.clone(),
                None => panic!("the fake OS has no answer for: {command}"),
            }
        }

        fn processors(&self) -> Option<u32> {
            self.processors
        }

        fn process_times(&self, names: &[&str]) -> Vec<ProcessTime> {
            self.processes
                .lock()
                .unwrap()
                .iter()
                .filter(|process| names.contains(&process.name.as_str()))
                .cloned()
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;
    use crate::work_folders::antivirus::{Share, Window};

    /// What `fsutil devdrv query` says on a machine whose policy allows Dev Drives.
    const DEV_DRIVES_ALLOWED: &str = "Developer volumes are enabled.\n\n\
        Developer volumes are protected by antivirus filter, by group policy.\n\n\
        Filters allowed on any developer volume, by group policy:\n    MsSecFlt\n";
    const TRUSTED: &str = "This is a trusted developer volume.\n\
        Developer volumes are protected by antivirus filter.\n";
    const DENIED: &str = "Failed to open the volume.\nError 5: Access is denied.\n";

    /// One check of a minute on 16 processors, with what antivirus used meanwhile (in
    /// processors kept busy) and what the check itself used.
    fn minute(antivirus: &[(&str, f64)], check: f64) -> Window {
        Window {
            at_ms: 1_000,
            millis: 60_000,
            processors: 16,
            antivirus: antivirus
                .iter()
                .map(|(name, busy)| (name.to_string(), (busy * 60_000.0).round() as u64))
                .collect(),
            check_cpu_ms: Some((check * 60_000.0).round() as u64),
            checks: None,
        }
    }

    fn share(windows: &[Window]) -> Share {
        Share::of(windows).unwrap()
    }

    fn lines(found: &[Finding]) -> String {
        found
            .iter()
            .map(Finding::line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Doctor's line, as [`Finding::line`] pads it.
    fn line(mark: &str, what: &str, detail: &str) -> String {
        format!("  {mark} {what:<22} {detail}")
    }

    fn statuses(found: &[Finding]) -> Vec<(Status, &'static str)> {
        found.iter().map(|f| (f.status, f.what)).collect()
    }

    fn windows_machine() -> Fake {
        Fake::new(Os::Windows)
            .var("USERPROFILE", r"C:\Users\me")
            .var("LOCALAPPDATA", r"C:\Users\me\AppData\Local")
            .volume(r"C:\", r"C:\", "NTFS")
            .volume(r"D:\", r"D:\", "ReFS")
            .answer("fsutil devdrv query", Ok(DEV_DRIVES_ALLOWED))
            .answer(
                "fsutil devdrv query C:",
                Err(ToolError::Failed(DENIED.into())),
            )
            .answer("fsutil devdrv query D:", Ok(TRUSTED))
    }

    const WORKTREES: &str = r"C:\Users\me\.proofkin-worktrees\p";
    const CLONES: &str = r"C:\Users\me\.proofkin-repos\p";

    /// #2268: on Windows, doctor names the volumes of a profile's worktrees, clones and caches
    /// that aren't Dev Drives while Dev Drives are allowed, grouped by volume, with what Defender
    /// costs their checks and the setup that fixes it; folders behind a junction count where it
    /// leads, and each volume is asked about once. A volume fsutil can't open unelevated is
    /// still known not to be one when it isn't ReFS.
    #[test]
    fn windows_names_work_folders_off_dev_drives_with_defenders_share_and_the_setup_fix() {
        let facts = windows_machine()
            .var("CARGO_HOME", r"D:\cargo")
            .link(WORKTREES, r"D:\worktrees\p")
            .exists(&[
                r"D:\worktrees\p",
                CLONES,
                r"D:\cargo",
                r"C:\Users\me\.rustup",
                r"C:\Users\me\AppData\Local\npm-cache",
            ]);
        let folders = work_folders(&facts, Path::new(WORKTREES), Path::new(CLONES));
        let what: Vec<&str> = folders.iter().map(|f| f.what.as_str()).collect();
        assert_eq!(
            what,
            [
                "the worktrees",
                "the clones",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "the npm cache"
            ]
        );

        let heavy = share(&[minute(
            &[
                ("MsMpEng", 6.8),
                ("MsSense", 0.9),
                ("MpDlpService", 0.3),
                ("SenseNdr", 0.1),
            ],
            0.8,
        )]);
        let found = check(&facts, "p", &folders, Some(&heavy));
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [
                (Status::Ok, DEV_DRIVE),
                (Status::Miss, DEV_DRIVE),
                (Status::Miss, ANTIVIRUS)
            ],
            "{all}"
        );
        let on_dev_drive = &found[0].detail;
        for want in [
            "D: is a Dev Drive, which Defender scans in performance mode",
            r"the worktrees (C:\Users\me\.proofkin-worktrees\p → D:\worktrees\p)",
            r"CARGO_HOME (D:\cargo)",
        ] {
            assert!(on_dev_drive.contains(want), "{want:?} in {on_dev_drive}");
        }
        let off = found[1].line();
        for want in [
            "MISS dev drive",
            "C: isn't a Dev Drive, and holds the clones (C:\\Users\\me\\.proofkin-repos\\p), \
             RUSTUP_HOME (C:\\Users\\me\\.rustup) and the npm cache",
            "Defender scans every file their builds write there in line with the write",
            "(Defender used 51% of the processors during the profile's last check)",
            "Dev Drives are allowed here",
            "Fix: proofkin setup work-drive --profile p",
        ] {
            assert!(off.contains(want), "{want:?} in {off}");
        }
        let antivirus = found[2].line();
        for want in [
            "MISS antivirus",
            "Defender used 51% of the processors (8.1 of 16, on average) during the \
             profile's last check, while the checks themselves used 0.8: MsMpEng 6.8, \
             MsSense 0.9, MpDlpService 0.3, SenseNdr 0.1",
            "Fix: move the work folders to a Dev Drive, which Defender scans in performance \
             mode: proofkin setup work-drive --profile p",
        ] {
            assert!(antivirus.contains(want), "{want:?} in {antivirus}");
        }
        assert_eq!(
            facts.ran(),
            [
                "fsutil devdrv query",
                "fsutil devdrv query D:",
                "fsutil devdrv query C:"
            ]
        );
    }

    /// #2268: on Windows, work folders all on trusted Dev Drives, with Defender taking little,
    /// are clean: only OK lines, and the setup isn't offered.
    #[test]
    fn windows_is_clean_when_the_work_folders_are_on_trusted_dev_drives() {
        let facts = windows_machine()
            .var("CARGO_HOME", r"D:\cargo")
            .var("RUSTUP_HOME", r"D:\rustup")
            .link(r"C:\Users\me\.proofkin-worktrees", r"D:\worktrees")
            .link(r"C:\Users\me\.proofkin-repos", r"D:\repos")
            .exists(&[r"D:\worktrees", r"D:\repos\p", r"D:\cargo", r"D:\rustup"]);
        let folders = work_folders(&facts, Path::new(WORKTREES), Path::new(CLONES));
        assert_eq!(folders.len(), 4, "{folders:?}");
        let light = minute(&[("MsMpEng", 0.4), ("MsSense", 0.1)], 2.0);
        let light = share(&[light.clone(), light.clone(), light]);
        let found = check(&facts, "p", &folders, Some(&light));
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [(Status::Ok, DEV_DRIVE), (Status::Ok, ANTIVIRUS)],
            "{all}"
        );
        for want in [
            r"the worktrees (C:\Users\me\.proofkin-worktrees\p → D:\worktrees\p, not made yet)",
            r"the clones (C:\Users\me\.proofkin-repos\p → D:\repos\p)",
            "Defender used 3% of the processors (0.5 of 16, on average) during the profile's \
             last 3 checks",
        ] {
            assert!(all.contains(want), "{want:?} in {all}");
        }
        assert!(!all.contains("proofkin setup work-drive"), "{all}");

        let idle = share(&[minute(&[], 1.0)]);
        let found = check(&facts, "p", &folders, Some(&idle));
        assert_eq!(
            found[1].line(),
            line(
                "OK  ",
                ANTIVIRUS,
                "no Defender process ran during the profile's last check"
            )
        );
    }

    /// #2268: on Windows, doctor says what fsutil leaves open and what Proofkin can't change: a
    /// Dev Drive Windows doesn't trust is a problem with its trust command; a ReFS volume
    /// fsutil couldn't open needs an elevated prompt to tell; a machine whose policy disallows
    /// Dev Drives gets no Dev Drive problem, and heavy Defender use there is fixed by asking
    /// its administrators; Defender's share not measured yet is a note.
    #[test]
    fn windows_says_untrusted_dev_drives_disallowed_ones_and_what_fsutil_couldnt_tell() {
        let facts = windows_machine()
            .volume(r"E:\", r"E:\", "ReFS")
            .answer(
                "fsutil devdrv query D:",
                Ok("This is not a trusted developer volume.\n"),
            )
            .answer(
                "fsutil devdrv query E:",
                Err(ToolError::Failed(DENIED.into())),
            )
            .var("CARGO_HOME", r"E:\cargo")
            .exists(&[r"D:\worktrees\p", r"E:\cargo"]);
        let folders = work_folders(
            &facts,
            Path::new(r"D:\worktrees\p"),
            Path::new(r"D:\repos\p"),
        );
        let found = check(&facts, "p", &folders, None);
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [
                (Status::Miss, DEV_DRIVE),
                (Status::Note, DEV_DRIVE),
                (Status::Note, ANTIVIRUS)
            ],
            "{all}"
        );
        for want in [
            "D: is a Dev Drive that Windows doesn't trust, so Defender scans every file builds \
             write there in line with the write",
            "it holds the worktrees (D:\\worktrees\\p) and the clones (D:\\repos\\p, not made \
             yet)",
            "Fix: proofkin setup work-drive --profile p, or from an elevated prompt: fsutil \
             devdrv trust D:",
            "couldn't tell whether E:, which holds CARGO_HOME (E:\\cargo), is a Dev Drive: \
             fsutil devdrv query E: said \"Failed to open the volume. Error 5: Access is \
             denied.\"; run proofkin doctor --profile p from an elevated prompt to tell",
        ] {
            assert!(all.contains(want), "{want:?} in {all}");
        }
        assert!(
            found[2]
                .detail
                .starts_with("not measured yet: Proofkin measures Defender's share"),
            "{all}"
        );

        let disallowed = windows_machine().answer(
            "fsutil devdrv query",
            Ok("Developer volumes are disabled by group policy.\n"),
        );
        let heavy = share(&[minute(&[("MsMpEng", 4.0)], 0.5)]);
        let found = check(&disallowed, "p", &folders, Some(&heavy));
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [(Status::Note, DEV_DRIVE), (Status::Miss, ANTIVIRUS)],
            "{all}"
        );
        for want in [
            "Dev Drives aren't allowed on this machine (Developer volumes are disabled by group \
             policy.)",
            "Fix: Dev Drives aren't allowed on this machine: ask its administrators to allow \
             them, then run proofkin setup work-drive --profile p",
        ] {
            assert!(all.contains(want), "{want:?} in {all}");
        }
        assert_eq!(disallowed.ran(), ["fsutil devdrv query"]);
    }

    /// #2268: in WSL, doctor names the worktrees, clones and caches under /mnt/ (Windows'
    /// drives, over 9P), links followed, with what it costs and the setup that moves them;
    /// folders on the distribution's own file system are clean. It runs no tool.
    #[test]
    fn wsl_names_work_folders_under_mnt_and_is_clean_on_its_own_file_system() {
        let facts = Fake::new(Os::Wsl)
            .var("HOME", "/home/me")
            .var("CARGO_HOME", "/mnt/d/cargo")
            .link("/home/me/.proofkin-repos/p", "/mnt/c/Users/me/repos/p")
            .exists(&[
                "/home/me/.proofkin-worktrees/p",
                "/mnt/c/Users/me/repos/p",
                "/mnt/d/cargo",
                "/home/me/.rustup",
            ]);
        let (worktrees, clones) = (
            Path::new("/home/me/.proofkin-worktrees/p"),
            Path::new("/home/me/.proofkin-repos/p"),
        );
        let folders = work_folders(&facts, worktrees, clones);
        assert_eq!(folders.len(), 4, "{folders:?}");
        let found = check(&facts, "p", &folders, None);
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [(Status::Miss, WSL), (Status::Note, ANTIVIRUS)],
            "{all}"
        );
        let miss = found[0].line();
        for want in [
            "MISS wsl file system",
            "the clones (/home/me/.proofkin-repos/p → /mnt/c/Users/me/repos/p) and CARGO_HOME \
             (/mnt/d/cargo) are under /mnt/, on Windows' file system, which WSL reaches over 9P",
            "builds there run many times slower than on the distribution's own file system",
            "Fix: proofkin setup work-drive --profile p moves them there",
        ] {
            assert!(miss.contains(want), "{want:?} in {miss}");
        }
        assert!(!miss.contains("the worktrees"), "{miss}");

        let home = Fake::new(Os::Wsl)
            .var("HOME", "/home/me")
            .exists(&["/home/me/.proofkin-worktrees/p", "/home/me/.cargo"]);
        let folders = work_folders(&home, worktrees, clones);
        let found = check(&home, "p", &folders, None);
        assert_eq!(
            found[0].line(),
            line(
                "OK  ",
                WSL,
                "the worktrees, clones and toolchain caches are on the distribution's own file \
                 system"
            )
        );
        assert!(facts.ran().is_empty() && home.ran().is_empty());
    }

    const DATA: &str = "/System/Volumes/Data";

    fn mac() -> Fake {
        Fake::new(Os::MacOs)
            .var("HOME", "/Users/me")
            .volume("/Users", DATA, "apfs")
            .answer(
                &format!("mdutil -s {DATA}"),
                Ok("/System/Volumes/Data:\n\tIndexing enabled. \n"),
            )
            .answer(
                "tmutil destinationinfo",
                Ok("====================================================\n\
                    Name          : Backups\nKind          : Local\n\
                    Mount Point   : /Volumes/Backups\nID            : 5D2C9E3A\n"),
            )
    }

    /// The command that asks Time Machine about `path` and each folder above it.
    fn isexcluded(path: &str) -> String {
        let mut paths = vec![path.to_owned()];
        let mut above = Path::new(path);
        while let Some(parent) = above.parent().filter(|p| p.parent().is_some()) {
            paths.push(parent.to_string_lossy().into_owned());
            above = parent;
        }
        format!("tmutil isexcluded {}", paths.join(" "))
    }

    /// #2268: on macOS, doctor names the work folders Spotlight indexes (their volume indexed,
    /// and no `.noindex` folder or `.metadata_never_index` file keeping it out) and those Time
    /// Machine backs up (no exclusion on them or above them), with what each costs and the
    /// setup that excludes them.
    #[test]
    fn macos_names_build_folders_spotlight_indexes_or_time_machine_backs_up() {
        let worktrees = "/Users/me/.proofkin-worktrees/p";
        let clones = "/Users/me/Work.noindex/repos/p";
        let cargo = "/Users/me/.cargo";
        let facts = mac()
            .exists(&[
                worktrees,
                clones,
                cargo,
                "/Users/me/.cargo/.metadata_never_index",
            ])
            .answer(
                &isexcluded(worktrees),
                Ok("[Included]    /Users/me/.proofkin-worktrees/p\n"),
            )
            .answer(
                &isexcluded(clones),
                Ok("[Included]    /Users/me/Work.noindex/repos/p\n\
                    [Excluded]    /Users/me/Work.noindex\n"),
            )
            .answer(&isexcluded(cargo), Ok("[Included]    /Users/me/.cargo\n"));
        let folders = work_folders(&facts, Path::new(worktrees), Path::new(clones));
        assert_eq!(folders.len(), 3, "{folders:?}");
        let found = check(&facts, "p", &folders, None);
        let all = lines(&found);
        assert_eq!(
            statuses(&found),
            [(Status::Miss, SPOTLIGHT), (Status::Miss, TIME_MACHINE)],
            "{all}"
        );
        let spotlight = found[0].line();
        for want in [
            "Spotlight indexes the worktrees (/Users/me/.proofkin-worktrees/p): it reads every \
             file their builds write",
            "Fix: proofkin setup work-drive --profile p adds Spotlight exclusions for them",
        ] {
            assert!(spotlight.contains(want), "{want:?} in {spotlight}");
        }
        let backups = found[1].line();
        for want in [
            "Time Machine backs up the worktrees (/Users/me/.proofkin-worktrees/p) and \
             CARGO_HOME (/Users/me/.cargo): every backup copies their build output and caches",
            "Fix: proofkin setup work-drive --profile p adds Time Machine exclusions for them",
        ] {
            assert!(backups.contains(want), "{want:?} in {backups}");
        }
        assert_eq!(
            facts
                .ran()
                .iter()
                .filter(|c| c.starts_with("mdutil"))
                .count(),
            1,
            "one volume, asked once"
        );
    }

    /// #2268: on macOS, work folders on a volume Spotlight doesn't index, with no Time Machine
    /// backup disk, are clean; and so are folders Time Machine excludes.
    #[test]
    fn macos_is_clean_without_indexing_or_backups_of_the_work_folders() {
        let worktrees = "/Users/me/.proofkin-worktrees/p";
        let clones = "/Users/me/.proofkin-repos/p";
        let unindexed = mac()
            .exists(&[worktrees, clones])
            .answer(
                &format!("mdutil -s {DATA}"),
                Ok("/System/Volumes/Data:\n\tIndexing disabled.\n"),
            )
            .answer(
                "tmutil destinationinfo",
                Err(ToolError::Failed(
                    "tmutil: No destinations configured.".into(),
                )),
            );
        let folders = work_folders(&unindexed, Path::new(worktrees), Path::new(clones));
        let found = check(&unindexed, "p", &folders, None);
        assert_eq!(
            lines(&found),
            [
                line(
                    "OK  ",
                    SPOTLIGHT,
                    "Spotlight indexes none of the work folders"
                ),
                line(
                    "OK  ",
                    TIME_MACHINE,
                    "Time Machine has no backup disk here, so it backs up none of the work \
                     folders"
                ),
            ]
            .join("\n")
        );

        let excluded = mac()
            .exists(&[
                worktrees,
                clones,
                "/Users/me/.proofkin-worktrees/.metadata_never_index",
            ])
            .exists(&["/Users/me/.proofkin-repos/.metadata_never_index"])
            .answer(
                &isexcluded(worktrees),
                Ok("[Included]    /Users/me/.proofkin-worktrees/p\n\
                    [Excluded]    /Users/me/.proofkin-worktrees\n"),
            )
            .answer(
                &isexcluded(clones),
                Ok("[Excluded]    /Users/me/.proofkin-repos/p\n"),
            );
        let found = check(&excluded, "p", &folders, None);
        assert_eq!(
            statuses(&found),
            [(Status::Ok, SPOTLIGHT), (Status::Ok, TIME_MACHINE)],
            "{}",
            lines(&found)
        );
    }

    /// #2268: on Linux, doctor reports an endpoint agent's share of the processors during the
    /// profile's last checks: a problem from a tenth of them, with what it costs and that its
    /// owners decide what it scans; otherwise OK, or a note until checks are measured.
    #[test]
    fn linux_reports_an_endpoint_agents_share_of_the_profiles_last_checks() {
        let facts = Fake::new(Os::Linux)
            .var("HOME", "/home/me")
            .exists(&["/home/me/.proofkin-worktrees/p"]);
        let folders = work_folders(
            &facts,
            Path::new("/home/me/.proofkin-worktrees/p"),
            Path::new("/home/me/.proofkin-repos/p"),
        );
        let heavy = share(&[
            minute(&[("wdavdaemon", 3.0)], 1.5),
            minute(&[("wdavdaemon", 4.4)], 1.5),
        ]);
        let found = check(&facts, "p", &folders, Some(&heavy));
        assert_eq!(statuses(&found), [(Status::Miss, ANTIVIRUS)]);
        let miss = found[0].line();
        for want in [
            "the endpoint agent (wdavdaemon) used 23% of the processors (3.7 of 16, on average) \
             during the profile's last 2 checks, while the checks themselves used 1.5: \
             wdavdaemon 3.7",
            "It scans each file their builds write, which slows the checks",
            "Proofkin never changes antivirus settings: ask the machine's administrators whether \
             it can leave out the worktrees (/home/me/.proofkin-worktrees/p) and the clones \
             (/home/me/.proofkin-repos/p)",
        ] {
            assert!(miss.contains(want), "{want:?} in {miss}");
        }

        let light = share(&[minute(&[("wdavdaemon", 0.2)], 1.0)]);
        let found = check(&facts, "p", &folders, Some(&light));
        assert_eq!(statuses(&found), [(Status::Ok, ANTIVIRUS)]);
        let none = share(&[minute(&[], 1.0)]);
        let found = check(&facts, "p", &folders, Some(&none));
        assert!(
            found[0]
                .line()
                .ends_with("no endpoint agent ran during the profile's last check")
        );
        let found = check(&facts, "p", &folders, None);
        assert_eq!(statuses(&found), [(Status::Note, ANTIVIRUS)]);
        assert!(facts.ran().is_empty());
    }

    /// #2268: the process list knows an antivirus process by its name as each OS shows it: a
    /// Windows image name with `.exe` in any case, or a Linux name cut to 15 bytes; and it reads
    /// Linux's `/proc` for their processor time, whatever their names hold.
    #[test]
    fn the_process_list_knows_antivirus_processes_as_each_os_names_them() {
        let names = ["MsMpEng", "wdavdaemon", "sophos_threat_detector"];
        assert_eq!(matching(&names, "MsMpEng.exe"), Some("MsMpEng"));
        assert_eq!(matching(&names, "msmpeng.EXE"), Some("MsMpEng"));
        assert_eq!(matching(&names, "wdavdaemon"), Some("wdavdaemon"));
        assert_eq!(
            matching(&names, "sophos_threat_d"),
            Some("sophos_threat_detector")
        );
        assert_eq!(matching(&names, "wdavdaemonx"), None);
        assert_eq!(matching(&names, "sophos_threat"), None);

        let proc = tempfile::tempdir().unwrap();
        let stat = |pid: &str, text: &str| {
            std::fs::create_dir_all(proc.path().join(pid)).unwrap();
            std::fs::write(proc.path().join(pid).join("stat"), text).unwrap();
        };
        stat(
            "812",
            "812 (wdavdaemon) S 1 812 812 0 -1 4194560 9 0 0 0 150 50 0 0 20 0 9 0 3 0 0",
        );
        stat(
            "90",
            "90 (sophos_threat_d) S 1 90 90 0 -1 0 0 0 0 0 7 3 0 0 20 0 1 0 3 0 0",
        );
        stat(
            "77",
            "77 (bash) S 1 77 77 0 -1 0 0 0 0 0 999 1 0 0 20 0 1 0 3 0 0",
        );
        stat(
            "5",
            "5 (odd) name) S 1 5 5 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 3 0 0",
        );
        std::fs::create_dir_all(proc.path().join("self")).unwrap();
        assert_eq!(
            parse_proc_stat("5 (odd) name) S 1 5 5 0 -1 0 0 0 0 0 1 1 0"),
            Some(("odd) name", 2))
        );
        assert_eq!(
            proc_times(proc.path(), &names, 100),
            [
                ProcessTime {
                    pid: 90,
                    name: "sophos_threat_detector".into(),
                    cpu_ms: 100
                },
                ProcessTime {
                    pid: 812,
                    name: "wdavdaemon".into(),
                    cpu_ms: 2_000
                },
            ]
        );
    }

    /// #2268: the program reads the machine's own process list for antivirus's processor time,
    /// through the thin calls the tests fake elsewhere: here it finds this test's own process
    /// by its name, with the time it used (on Windows and Linux; macOS has no list to read).
    #[test]
    fn the_system_process_list_finds_a_running_process_with_its_processor_time() {
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
        // Busy for longer than the OS's clock tick, whatever the build's optimization.
        let started = std::time::Instant::now();
        let mut sum = 0u64;
        while started.elapsed() < std::time::Duration::from_millis(200) {
            for i in 0..100_000u64 {
                sum = std::hint::black_box(sum.wrapping_add(i.wrapping_mul(i)));
            }
        }
        assert!(sum > 0);
        let found = SystemFacts.process_times(&[name.as_str()]);
        if cfg!(any(windows, target_os = "linux")) {
            let own = found
                .iter()
                .find(|process| process.pid == std::process::id())
                .unwrap_or_else(|| panic!("{name} in {found:?}"));
            assert_eq!(own.name, name);
            assert!(own.cpu_ms > 0, "{own:?}");
        } else {
            assert!(found.is_empty(), "{found:?}");
        }
    }
}
