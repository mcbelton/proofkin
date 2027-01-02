//! Downloads, checks and unpacks the tools Proofkin brings for a model's shell (#4895), such as
//! PowerShell 7, for this user only and without administrator rights.
//!
//! A tool is a zip or tar.gz archive of its project's own release, fixed in this release of
//! Proofkin with its SHA-256. It lands in `<tools>/<name>/<version>`, one copy for all profiles:
//!
//! - [`bring`] gives a version, held while it is used ([`InUse`]), and gets it when it isn't
//!   there. The archive is checked whole, in memory, and those same bytes are unpacked into a
//!   new folder beside the version's, renamed to it once complete: so a version's folder that
//!   is there is complete. What a crash leaves behind is never used, and goes later.
//! - [`remove_older`] removes the versions older than the one this release brings, once nothing
//!   uses them.
//!
//! [`missing`] brings those that a machine has none of.
//!
//! Beside the versions are empty lock files, which the system releases when a process ends:
//! `.lock`, held by the one process that brings or removes a version, and `<version>.lock`,
//! shared by all who use that version. They stay when a version goes, so that everyone always
//! locks the same file. A version without its lock isn't one Proofkin brought: it is neither
//! used nor removed.
//!
//! No folder here is ever a link: what is locked, unpacked and removed would be in another one.

use std::cell::Cell;
use std::fmt::{self, Display};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::bufread::MultiGzDecoder;
use reqwest::{StatusCode, Url};

use crate::evidence::sha256_hex;
use crate::plugins::windows_archive_name_ok;
use crate::upgrade::read_bounded;
use crate::workiq::client::http_client_builder;

pub mod missing;

/// The largest archive downloaded: PowerShell's is 110 MB.
const MAX_ARCHIVE: usize = 256 * 1024 * 1024;
/// How much an archive may unpack to: PowerShell's is 256 MB, and Node.js's holds npm with its
/// thousands of small files.
const UNPACKED: Limits = Limits {
    entries: 30_000,
    bytes: 1024 * 1024 * 1024,
};
/// How much of a tar may come before an entry's content, with its long name and the rest of the
/// entry before, and after the last entry: the tar reader holds a long name in memory.
const TAR_HEADERS: u64 = 64 * 1024;
const TAR_BLOCK: usize = 512;
const CONNECT_LIMIT: Duration = Duration::from_secs(30);
/// How long a download may stand still.
const IDLE_LIMIT: Duration = Duration::from_secs(60);
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(15 * 60);
const REDIRECTS: usize = 5;
/// How long an agent waits for another process that brings the same tool: its download, and
/// time to unpack it.
const WAIT: Duration = Duration::from_secs(20 * 60);
const POLL: Duration = Duration::from_millis(250);

/// A new version's folder while it is unpacked, and an old one's while it is removed: only the
/// holder of `.lock` has any, so all that it finds are left behind.
const NEW: &str = ".new-";
const OLD: &str = ".old-";

/// A tool Proofkin brings. All of it is part of the release (`'static`): nothing here comes
/// from a plan, a peer, a repository or a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// Its name, and its folder's in `tools`.
    pub name: &'static str,
    /// Its version, and its folder's name in the tool's: numbers apart by dots.
    pub version: &'static str,
    /// Where its archive is: an `https://` address.
    pub url: &'static str,
    /// The archive's name, as errors say it: a tar.gz when it ends with `.tar.gz`, else a zip.
    pub archive: &'static str,
    /// The SHA-256 of the whole archive, in hex.
    pub sha256: &'static str,
    /// The folder in the archive whose content is the tool (`node-v24.12.0-win-x64`): the rest
    /// of the archive is left out. None when the tool is at the archive's top.
    pub folder: Option<&'static str>,
}

/// Why a tool couldn't be brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Its server can't be reached.
    NoNetwork,
    /// A proxy, a firewall or a program that reads encrypted connections stands in the way.
    Blocked,
    /// Its server doesn't give the archive.
    Refused,
    /// The download broke off or took too long.
    BrokenOff,
    /// The download is larger than any tool's archive.
    TooLarge,
    /// The download isn't the archive this release names.
    WrongChecksum,
    /// The archive isn't one Proofkin unpacks.
    BadArchive,
    /// The disk, or the user's quota on it, is full.
    NoSpace,
    /// The tools folder can't be written.
    NotWritable,
    /// Another process kept bringing it for longer than [`WAIT`].
    Busy,
    /// Its folder is there without its program.
    NoProgram,
    /// Its folder is there but can't be used, and may hold what isn't the tool's.
    Unusable,
}

/// How soon a running worker tries again to bring a tool that couldn't be brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Again {
    Soon,
    /// Each try may download the whole archive again.
    Seldom,
}

impl Reason {
    /// How soon trying again can help, if it may pass while the worker runs.
    pub(crate) fn again(self) -> Option<Again> {
        match self {
            Self::NoNetwork | Self::Blocked | Self::Refused | Self::BrokenOff | Self::Busy => {
                Some(Again::Soon)
            }
            Self::NoSpace | Self::NotWritable => Some(Again::Seldom),
            Self::TooLarge
            | Self::WrongChecksum
            | Self::BadArchive
            | Self::NoProgram
            | Self::Unusable => None,
        }
    }
}

/// A tool couldn't be brought: why, and in words what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BringError {
    pub reason: Reason,
    /// The tool and its version, once known.
    tool: Option<String>,
    text: String,
}

impl BringError {
    fn new(reason: Reason, text: impl Into<String>) -> Self {
        Self {
            reason,
            tool: None,
            text: text.into(),
        }
    }

    /// Why, for other machines: without this machine's paths, which the error itself names.
    pub fn for_peers(&self) -> String {
        let why = match self.reason {
            Reason::NoSpace => "the disk is full",
            Reason::NotWritable => "its folder can't be written",
            Reason::Busy => "another Proofkin process kept its folder busy",
            Reason::NoProgram => {
                "its program is gone from its folder: a security program may have removed it"
            }
            Reason::Unusable => {
                "its folder can't be used, as with a credential store in it: look at what is in it, \
                 and don't remove it"
            }
            _ => &self.text,
        };
        why.to_owned()
    }

    fn about(mut self, tool: &Tool) -> Self {
        self.tool = Some(format!("{} {}", tool.name, tool.version));
        self
    }
}

impl Display for BringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(tool) = &self.tool {
            write!(formatter, "could not bring {tool}: ")?;
        }
        formatter.write_str(&self.text)
    }
}

impl std::error::Error for BringError {}

type Brought<T> = Result<T, BringError>;

/// A version in use: it isn't removed while this is held, by this process or another.
#[derive(Debug)]
pub struct InUse {
    dir: PathBuf,
    lock: File,
}

impl InUse {
    /// The tool's folder, `<tools>/<name>/<version>`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

/// `tool` in the folder `tools`, held for use: the version there, or else downloaded, checked
/// and unpacked. While another process brings it, this waits and takes the result, or brings it
/// itself when the other failed.
pub async fn bring(tool: &Tool, tools: &Path) -> Brought<InUse> {
    bring_with(*tool, tools, Downloads::default()).await
}

/// Version `version` of the tool `name` in the folder `tools`, held for use, without
/// downloading anything: none when it isn't there, or is being removed.
pub fn hold(name: &str, version: &str, tools: &Path) -> io::Result<Option<InUse>> {
    Place::new(name, tools).hold(version)
}

/// Whether Proofkin brought version `version` of the tool `name` to the folder `tools`.
pub(crate) fn is_there(name: &str, version: &str, tools: &Path) -> bool {
    Place::new(name, tools).has(version)
}

/// What [`remove_older`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Older {
    /// The versions it removed.
    pub removed: Vec<String>,
    /// The older versions still there, each with why.
    pub kept: Vec<(String, String)>,
}

/// Removes the versions of the tool `name` in the folder `tools` that are older than `version`
/// and that nothing uses, and what an interrupted download or removal left. A newer version
/// stays: another Proofkin on this machine may be a later release. So does a folder Proofkin
/// didn't bring, such as an owner's own beside the program. Does nothing while another
/// process brings or removes a version. It deletes thousands of files: call it where blocking
/// is fine.
pub fn remove_older(name: &str, version: &str, tools: &Path) -> io::Result<Older> {
    let place = Place::new(name, tools);
    let mut older = Older::default();
    if !is_folder(&place.dir) {
        return Ok(older);
    }
    let Some(_lock) = place.try_lock()? else {
        return Ok(older);
    };
    place.remove_leftovers();
    for found in older_there(name, version, tools)? {
        match place.remove(&found) {
            Ok(true) => older.removed.push(found),
            Ok(false) => older.kept.push((found, "in use".to_owned())),
            // On Windows, also a program that still runs from it without holding it.
            Err(error) => older.kept.push((found, error.to_string())),
        }
    }
    Ok(older)
}

/// The versions of the tool `name` in the folder `tools` that [`remove_older`] would remove.
pub(crate) fn older_there(name: &str, version: &str, tools: &Path) -> io::Result<Vec<String>> {
    let place = Place::new(name, tools);
    let mut older = Vec::new();
    if !is_folder(&place.dir) {
        return Ok(older);
    }
    for entry in fs::read_dir(&place.dir)? {
        let Some(found) = entry?.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if found.starts_with(|c: char| c.is_ascii_digit())
            && numbers(&found) < numbers(version)
            && place.has(&found)
        {
            older.push(found);
        }
    }
    Ok(older)
}

/// The numbers in a version, in order: 7.10.0 comes after 7.9.1.
fn numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(u64::MAX))
        .collect()
}

async fn bring_with(tool: Tool, tools: &Path, downloads: Downloads) -> Brought<InUse> {
    async {
        let place = Place::new(tool.name, tools);
        let failed = |error| write_failed(error, &place.dir);
        if let Some(held) = place.hold(tool.version).map_err(failed)? {
            return Ok(held);
        }
        fs::create_dir_all(&place.dir).map_err(failed)?;
        not_a_link(&place.dir)?;
        let lock = place.lock().await?;
        // Whoever held the lock may have brought it.
        if let Some(held) = place.hold(tool.version).map_err(failed)? {
            return Ok(held);
        }
        // Nothing removes a version now: what is still in its place is none Proofkin brought.
        let version = place.dir.join(tool.version);
        if fs::symlink_metadata(&version).is_ok() {
            return Err(in_the_way(&version));
        }
        let archive = downloads.fetch(&tool).await?;
        // The lock goes along: when this future is dropped, the unpacking still ends alone.
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            place.install(&tool, &archive, UNPACKED)
        })
        .await
        .map_err(|error| {
            let text = format!("unpacking {} stopped: {error}", tool.archive);
            BringError::new(Reason::NotWritable, text)
        })?
    }
    .await
    .map_err(|error: BringError| error.about(&tool))
}

/// How a tool's archive is downloaded: over HTTPS only.
#[derive(Debug, Clone, Copy, Default)]
struct Downloads {
    /// The one server that a test's downloads come from, over plain HTTP. Release builds don't
    /// have it.
    #[cfg(test)]
    local: Option<std::net::SocketAddr>,
}

impl Downloads {
    /// Whether a download may ask at `url`.
    fn allows(self, url: &Url) -> bool {
        url.scheme() == "https" || self.is_local(url)
    }

    #[cfg(not(test))]
    fn is_local(self, _url: &Url) -> bool {
        false
    }

    #[cfg(test)]
    fn is_local(self, url: &Url) -> bool {
        self.local.is_some_and(|local| {
            url.scheme() == "http"
                && url.host_str() == Some(local.ip().to_string().as_str())
                && url.port() == Some(local.port())
        })
    }

    /// The archive of `tool`, not checked yet.
    async fn fetch(self, tool: &Tool) -> Brought<Vec<u8>> {
        let url = Url::parse(tool.url)
            .ok()
            .filter(|url| self.allows(url))
            .ok_or_else(|| {
                let text = format!("{} isn't an https:// address", tool.url);
                BringError::new(Reason::Blocked, text)
            })?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let http = http_client_builder(DOWNLOAD_LIMIT)
            .and_then(|builder| {
                Ok(builder
                    .connect_timeout(CONNECT_LIMIT)
                    .read_timeout(IDLE_LIMIT)
                    .user_agent(concat!("proofkin/", env!("CARGO_PKG_VERSION")))
                    .https_only(!self.is_local(&url))
                    .referer(false)
                    .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                        if !self.allows(attempt.url()) {
                            attempt.error("redirected to an address that isn't https://")
                        } else if attempt.previous().len() > REDIRECTS {
                            attempt.error("redirected too often")
                        } else {
                            attempt.follow()
                        }
                    }))
                    .build()?)
            })
            .map_err(|error| {
                let text = format!("could not set up the download: {error:#}");
                BringError::new(Reason::Refused, text)
            })?;
        let failed = |error| download_failed(error, &host, tool.archive);
        let response = http.get(url).send().await.map_err(failed)?;
        let status = response.status();
        if !status.is_success() {
            return Err(status_refused(status, &host, tool.archive));
        }
        read_bounded(response, MAX_ARCHIVE).await.map_err(|error| {
            match error.downcast::<reqwest::Error>() {
                Ok(error) => failed(error),
                Err(error) => {
                    let text = format!("{} from {host} is refused: {error}", tool.archive);
                    BringError::new(Reason::TooLarge, text)
                }
            }
        })
    }
}

fn blocked(what: &str, host: &str) -> BringError {
    let text = format!(
        "{what}. A proxy, a firewall or a security program blocks the download: allow {host}, or \
         try on another network"
    );
    BringError::new(Reason::Blocked, text)
}

fn status_refused(status: StatusCode, host: &str, archive: &str) -> BringError {
    if matches!(
        status,
        StatusCode::FORBIDDEN
            | StatusCode::PROXY_AUTHENTICATION_REQUIRED
            | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
            | StatusCode::NETWORK_AUTHENTICATION_REQUIRED
    ) {
        return blocked(&format!("asked for {archive}, {host} said {status}"), host);
    }
    let text = format!("{host} doesn't give {archive} ({status}): try again later");
    BringError::new(Reason::Refused, text)
}

fn download_failed(error: reqwest::Error, host: &str, archive: &str) -> BringError {
    let (timeout, connect, redirect) =
        (error.is_timeout(), error.is_connect(), error.is_redirect());
    let tls = has_tls_error(&error);
    let detail = format!("{:#}", anyhow::Error::from(error.without_url()));
    if redirect || tls || detail.contains("tunnel error") {
        let what = format!("could not get {archive} from {host} ({detail})");
        return blocked(&what, host);
    }
    if connect {
        let text = format!(
            "no network: could not reach {host} ({detail}). Check this machine's connection, and \
             that no firewall blocks {host}, then try again"
        );
        return BringError::new(Reason::NoNetwork, text);
    }
    let what = match timeout {
        true => "took too long",
        false => "broke off",
    };
    let text = format!("the download of {archive} from {host} {what} ({detail}): try again");
    BringError::new(Reason::BrokenOff, text)
}

/// Whether TLS failed, as when a program on the way answers in the server's place.
fn has_tls_error(error: &(dyn std::error::Error + 'static)) -> bool {
    if error.is::<rustls::Error>() {
        return true;
    }
    // An I/O error skips the error it wraps in its `source`.
    let wrapped = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
        .is_some_and(|inner| has_tls_error(inner));
    wrapped || error.source().is_some_and(has_tls_error)
}

/// Why `path` couldn't be written.
fn write_failed(error: io::Error, path: &Path) -> BringError {
    // Windows also says a disk is full as ERROR_HANDLE_DISK_FULL, which has no kind.
    let full = matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    ) || cfg!(windows) && error.raw_os_error() == Some(39);
    let path = path.display();
    if full {
        let text = format!("no space left to write {path} ({error}): free some, then try again");
        return BringError::new(Reason::NoSpace, text);
    }
    let text = format!(
        "could not write {path} ({error}): check that you may write there and that no security \
         program keeps Proofkin from it"
    );
    BringError::new(Reason::NotWritable, text)
}

/// Whether `path` is a folder itself, not a link to one.
fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// Whether `path` is a file itself, not a link to one.
fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_file())
}

fn not_a_link(folder: &Path) -> Brought<()> {
    is_folder(folder)
        .then_some(())
        .ok_or_else(|| in_the_way(folder))
}

fn in_the_way(path: &Path) -> BringError {
    let text = format!(
        "{} is a link, a file or a folder that Proofkin didn't make, where it keeps one of its \
         own: remove it, then try again",
        path.display()
    );
    BringError::new(Reason::NotWritable, text)
}

/// A tool's folder, `<tools>/<name>`, with its versions.
struct Place {
    dir: PathBuf,
}

impl Place {
    fn new(name: &str, tools: &Path) -> Self {
        Self {
            dir: tools.join(name),
        }
    }

    fn version_lock_path(&self, version: &str) -> PathBuf {
        self.dir.join(format!("{version}.lock"))
    }

    fn version_lock(&self, version: &str) -> io::Result<File> {
        open_lock(&self.version_lock_path(version))
    }

    /// Whether version `version` is there as [`Self::install`] leaves one: a folder with its
    /// lock, neither of them a link.
    fn has(&self, version: &str) -> bool {
        is_folder(&self.dir)
            && is_folder(&self.dir.join(version))
            && is_file(&self.version_lock_path(version))
    }

    fn hold(&self, version: &str) -> io::Result<Option<InUse>> {
        if !self.has(version) {
            return Ok(None);
        }
        let dir = self.dir.join(version);
        let lock = self.version_lock(version)?;
        match lock.try_lock_shared() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let held = InUse { dir, lock };
        // It may have been removed before it was locked.
        Ok(is_folder(&held.dir).then_some(held))
    }

    /// Takes `.lock`, or none while another process has it.
    fn try_lock(&self) -> io::Result<Option<File>> {
        let lock = open_lock(&self.dir.join(".lock"))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Takes `.lock`, waiting up to [`WAIT`] while another process has it.
    async fn lock(&self) -> Brought<File> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let lock = self
                .try_lock()
                .map_err(|error| write_failed(error, &self.dir))?;
            if let Some(lock) = lock {
                return Ok(lock);
            }
            if tokio::time::Instant::now() >= deadline {
                let text = format!(
                    "another proofkin process has been changing {} for {} minutes: try again, or \
                     restart that process if it hangs",
                    self.dir.display(),
                    WAIT.as_secs() / 60
                );
                return Err(BringError::new(Reason::Busy, text));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Checks `archive` and makes it the tool's version. The caller holds `.lock`.
    fn install(&self, tool: &Tool, archive: &[u8], limits: Limits) -> Brought<InUse> {
        let got = sha256_hex(archive);
        if !got.eq_ignore_ascii_case(tool.sha256) {
            let text = format!(
                "wrong checksum: the download isn't the {} this release names (its SHA-256 is \
                 {got}, not {}), so it wasn't unpacked. A proxy or a security program may have \
                 changed it: try again, or on another network",
                tool.archive, tool.sha256
            );
            return Err(BringError::new(Reason::WrongChecksum, text));
        }
        self.remove_leftovers();
        let staged = Staged(self.dir.join(format!("{NEW}{}", uuid::Uuid::new_v4())));
        fs::create_dir(&staged.0).map_err(|error| write_failed(error, &staged.0))?;
        unpack(archive, tool, &staged.0, limits)?;
        let dir = self.dir.join(tool.version);
        let failed = |error| write_failed(error, &dir);
        // Its lock first: it says that the version is Proofkin's.
        self.version_lock(tool.version).map_err(failed)?;
        rename_when_free(&staged.0, &dir).map_err(failed)?;
        self.hold(tool.version)
            .map_err(failed)?
            .ok_or_else(|| failed(ErrorKind::NotFound.into()))
    }

    /// Removes version `version`: false when it is in use. The caller holds `.lock`.
    fn remove(&self, version: &str) -> io::Result<bool> {
        let lock = self.version_lock(version)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        // Renamed first, so that a version removed by half is never used.
        let old = self.dir.join(format!("{OLD}{}", uuid::Uuid::new_v4()));
        fs::rename(self.dir.join(version), &old)?;
        // What can't be deleted yet goes with the leftovers next time.
        let _ = fs::remove_dir_all(old);
        Ok(true)
    }

    /// Removes the folders an interrupted download or removal left. One that can't go yet, as
    /// while a security program reads it, is tried again next time: nothing uses it.
    fn remove_leftovers(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(NEW) || name.starts_with(OLD) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// Opens the lock `path`, made if missing. Not through a link, which could make a file elsewhere.
fn open_lock(path: &Path) -> io::Result<File> {
    if fs::symlink_metadata(path).is_ok() && !is_file(path) {
        let text = format!("{} is a link or a folder: remove it", path.display());
        return Err(io::Error::new(ErrorKind::AlreadyExists, text));
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// A version's folder while it is unpacked: removed unless it was renamed.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        // Left for `remove_leftovers` when it can't go now.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Renames the folder `from`. On Windows a security program that reads the new files keeps it
/// from being renamed for a moment, which is waited for.
fn rename_when_free(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && tries < 100
                    && matches!(
                        error.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
                    ) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            renamed => return renamed,
        }
    }
}

#[derive(Clone, Copy)]
struct Limits {
    /// Files and folders in the archive.
    entries: usize,
    /// Bytes of files, unpacked.
    bytes: u64,
}

/// What an entry of an archive is: a link or a device is none of the first two.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Other,
}

/// Unpacks the `archive` of `tool` into the empty folder `root`.
fn unpack(archive: &[u8], tool: &Tool, root: &Path, limits: Limits) -> Brought<()> {
    let bad = |what: String| {
        let text = format!("{} can't be unpacked: {what}", tool.archive);
        BringError::new(Reason::BadArchive, text)
    };
    let is_tar = tool.archive.ends_with(".tar.gz");
    let mut left = limits.bytes;
    let mut files = 0;
    // Unpacks one entry, and returns how many bytes a file had.
    let mut put = |name: &str, kind: Kind, entry: &mut dyn Read| {
        if kind == Kind::Other {
            return Err(bad(format!("{name:?} is a link or a special file")));
        }
        let path = safe_path(name).ok_or_else(|| {
            bad(format!(
                "{name:?} would leave its folder or isn't a file name"
            ))
        })?;
        let inside = match tool.folder {
            None => Some(path.as_path()),
            Some(folder) => path.strip_prefix(folder).ok(),
        };
        if inside.is_none() && !is_tar {
            return Ok(0);
        }
        let target = root.join(inside.unwrap_or(Path::new("")));
        let failed = |error: io::Error| match error.kind() {
            ErrorKind::InvalidData
            | ErrorKind::InvalidInput
            | ErrorKind::UnexpectedEof
            | ErrorKind::AlreadyExists => bad(format!("{name:?}: {error}")),
            _ => write_failed(error, &target),
        };
        if kind == Kind::Folder {
            fs::create_dir_all(&target).map_err(failed)?;
            return Ok(0);
        }
        // What is outside the tool's folder is unpacked to nowhere: a tar has no other way past it.
        let mut file: Box<dyn Write> = Box::new(io::sink());
        if inside.is_some() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(failed)?;
            }
            file = Box::new(File::create_new(&target).map_err(failed)?);
            files += 1;
        }
        // One byte more than may be written tells a file over the limit from one at it.
        let written = io::copy(&mut entry.take(left + 1), &mut file).map_err(failed)?;
        left = left
            .checked_sub(written)
            .ok_or_else(|| bad(format!("it unpacks to more than {} bytes", limits.bytes)))?;
        Ok(written)
    };
    if is_tar {
        untar(archive, limits.entries, bad, &mut put)?;
    } else {
        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| bad(e.to_string()))?;
        if zip.len() > limits.entries {
            return Err(bad(format!("it has more than {} entries", limits.entries)));
        }
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(|e| bad(e.to_string()))?;
            let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
            let kind = match entry.unix_mode().unwrap_or_default() & 0o170000 {
                // A file, a folder, or an archive that doesn't say.
                0 | 0o100000 | 0o040000 if entry.is_dir() => Kind::Folder,
                0 | 0o100000 | 0o040000 => Kind::File,
                _ => Kind::Other,
            };
            put(&name, kind, &mut entry)?;
        }
    }
    if files == 0 {
        return Err(bad(match tool.folder {
            Some(folder) => format!("it has no files in {folder}"),
            None => "it has no files".to_owned(),
        }));
    }
    Ok(())
}

/// Has `put` unpack each entry of the tar.gz `archive`, which may have `most`.
fn untar(
    archive: &[u8],
    most: usize,
    bad: impl Fn(String) -> BringError,
    put: &mut dyn FnMut(&str, Kind, &mut dyn Read) -> Brought<u64>,
) -> Brought<()> {
    let allowed = Cell::new(TAR_HEADERS);
    let mut tar = tar::Archive::new(Metered {
        inner: MultiGzDecoder::new(archive),
        allowed: &allowed,
    });
    let unread = |error: io::Error| bad(error.to_string());
    for (index, entry) in tar.entries().map_err(unread)?.enumerate() {
        let mut entry = entry.map_err(unread)?;
        if index == most {
            return Err(bad(format!("it has more than {most} entries")));
        }
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let kind = entry.header().entry_type();
        let kind = match (kind.is_file(), kind.is_dir()) {
            (true, _) if !name.ends_with('/') => Kind::File,
            // An old tar tells a folder only by its name.
            (true, _) | (_, true) => Kind::Folder,
            _ => Kind::Other,
        };
        let size = entry.size();
        if kind == Kind::Folder && size != 0 {
            return Err(bad(format!("{name:?} is a folder with content of its own")));
        }
        // The limit on what is unpacked bounds a file.
        allowed.set(u64::MAX);
        if put(&name, kind, &mut entry)? != size && kind == Kind::File {
            return Err(bad(format!("{name:?} breaks off")));
        }
        allowed.set(TAR_HEADERS);
    }
    // The checksum of the gzip comes last, and is checked only when read.
    let mut rest = Vec::new();
    tar.into_inner().read_to_end(&mut rest).map_err(unread)?;
    // Two empty blocks end a tar, and the reader stops after the first.
    if rest.len() < TAR_BLOCK {
        return Err(bad("it breaks off".to_owned()));
    }
    if rest.iter().any(|byte| *byte != 0) {
        return Err(bad("it goes on after its end".to_owned()));
    }
    Ok(())
}

/// The unpacked stream of a tar.gz, which gives no more than is `allowed`.
struct Metered<'a, R> {
    inner: R,
    allowed: &'a Cell<u64>,
}

impl<R: Read> Read for Metered<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let allowed = self.allowed.get();
        if allowed == 0 && !buffer.is_empty() {
            // The stream may end right at the limit.
            if self.inner.read(&mut [0])? == 0 {
                return Ok(0);
            }
            let text = "what it has beside its files is too long";
            return Err(io::Error::new(ErrorKind::InvalidData, text));
        }
        let most = buffer
            .len()
            .min(usize::try_from(allowed).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buffer[..most])?;
        self.allowed.set(allowed - read as u64);
        Ok(read)
    }
}

/// The path of the archive entry `name` in the folder it is unpacked to: none for one that
/// could lead out of it, or that Windows takes for something else than a file in it (a drive,
/// another data stream, a device). The rules are the same on every system.
fn safe_path(name: &str) -> Option<PathBuf> {
    let separator = ['/', '\\'];
    let name = name.strip_suffix(separator).unwrap_or(name);
    name.split(separator)
        // Refuses `.` and `..` too, as names that end with a dot.
        .map(|part| (!part.is_empty() && windows_archive_name_ok(part)).then_some(part))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    const PROGRAM: (&str, &str) = ("tool.exe", "the program");
    const LICENSE: (&str, &str) = ("LICENSE.txt", "MIT");

    pub(crate) fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, text) in files {
            if name.ends_with('/') {
                zip.add_directory(*name, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
        }
        zip.finish().unwrap().into_inner()
    }

    pub(crate) fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    /// Tool `t`, whose archive is `archive`, at `url`.
    fn tool(version: &'static str, url: String, archive: &[u8]) -> Tool {
        Tool {
            name: "t",
            version,
            url: leak(url),
            archive: "t.zip",
            sha256: leak(sha256_hex(archive)),
            folder: None,
        }
    }

    pub(crate) fn ok(body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.as_bytes(), body].concat()
    }

    /// What a [`Server`] answers, by path.
    type Answers = Vec<(&'static str, Vec<u8>)>;

    /// A server on this machine that gives each path its answer, byte for byte, and closes.
    pub(crate) struct Server {
        address: SocketAddr,
        asked: Arc<AtomicUsize>,
        answers: Arc<Mutex<Answers>>,
    }

    impl Server {
        pub(crate) async fn start(answers: Answers) -> Self {
            let given = Arc::new(Mutex::new(answers));
            let answers = given.clone();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let asked = Arc::new(AtomicUsize::new(0));
            let count = asked.clone();
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    count.fetch_add(1, Ordering::SeqCst);
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                        match stream.read(&mut buffer).await {
                            Ok(read) if read > 0 => request.extend_from_slice(&buffer[..read]),
                            _ => break,
                        }
                        // A TLS greeting, which has no such end.
                        if request[0] == 0x16 {
                            break;
                        }
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    let answer = answers
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(path, _)| request.starts_with(&format!("GET {path} ")))
                        .map_or_else(
                            || b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                            |(_, answer)| answer.clone(),
                        );
                    // A client that refuses the answer may be gone already.
                    let _ = stream.write_all(&answer).await;
                    let _ = stream.shutdown().await;
                }
            });
            Self {
                address,
                asked,
                answers: given,
            }
        }

        /// Gives `path`, which had none, its `answer` from now on.
        pub(crate) fn answer(&self, path: &'static str, answer: Vec<u8>) {
            self.answers.lock().unwrap().push((path, answer));
        }

        pub(crate) fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.address)
        }

        /// Downloads from this server.
        pub(super) fn downloads(&self) -> Downloads {
            Downloads {
                local: Some(self.address),
            }
        }

        async fn bring(&self, tool: Tool, tools: &Path) -> Brought<InUse> {
            bring_with(tool, tools, self.downloads()).await
        }

        pub(crate) fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    /// The folders in the tool's folder: its versions, and any left behind.
    fn folders(tools: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(tools.join("t"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_dir())
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_tool_is_brought_into_a_folder_with_spaces_and_letters_beyond_ascii() {
        let archive = zip_of(&[PROGRAM, LICENSE, ("lib/", ""), ("lib/a.txt", "a")]);
        let moved = b"HTTP/1.1 302 Found\r\nLocation: /real.zip\r\nContent-Length: 0\r\n\r\n";
        let server = Server::start(vec![
            ("/t.zip", moved.to_vec()),
            ("/real.zip", ok(&archive)),
        ])
        .await;
        for user in ["A User With Spaces", "Zoë Đặng 山田"] {
            let home = tempfile::tempdir().unwrap();
            let tools = home.path().join(user).join("tools");
            let tool = tool("1.0.0", server.url("/t.zip"), &archive);
            let held = server.bring(tool, &tools).await.unwrap();
            assert_eq!(held.dir(), tools.join("t").join("1.0.0"));
            assert_eq!(read(held.dir(), PROGRAM.0), PROGRAM.1);
            assert_eq!(read(held.dir(), LICENSE.0), LICENSE.1);
            assert_eq!(read(held.dir(), "lib/a.txt"), "a");
            // It is there now: nothing is asked again.
            let asked = server.asked();
            server.bring(tool, &tools).await.unwrap();
            assert_eq!(server.asked(), asked);
            assert!(hold("t", "1.0.0", &tools).unwrap().is_some());
            assert!(hold("t", "2.0.0", &tools).unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn an_archives_own_folder_becomes_the_versions_folder() {
        let archive = zip_of(&[
            ("t-v1/", ""),
            ("t-v1/tool.exe", "the program"),
            ("t-v1/LICENSE.txt", "MIT"),
            ("t-v1/node_modules/npm/a.js", "a"),
            ("other/b.txt", "b"),
        ]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tools = tempfile::tempdir().unwrap();
        let own = Tool {
            folder: Some("t-v1"),
            ..tool("1.0.0", server.url("/t.zip"), &archive)
        };
        let held = server.bring(own, tools.path()).await.unwrap();
        assert_eq!(read(held.dir(), "tool.exe"), "the program");
        assert_eq!(read(held.dir(), "LICENSE.txt"), "MIT");
        assert_eq!(read(held.dir(), "node_modules/npm/a.js"), "a");
        assert_eq!(fs::read_dir(held.dir()).unwrap().count(), 3);

        let absent = Tool {
            version: "2.0.0",
            folder: Some("t-v2"),
            ..own
        };
        let error = server.bring(absent, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::BadArchive, "{error}");
        assert_eq!(folders(tools.path()), ["1.0.0"]);
    }

    #[tokio::test]
    async fn a_download_with_the_wrong_checksum_is_not_unpacked() {
        let archive = zip_of(&[PROGRAM]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tools = tempfile::tempdir().unwrap();
        let tool = tool("1.0.0", server.url("/t.zip"), b"another archive");
        let error = server.bring(tool, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::WrongChecksum, "{error}");
        let text = error.to_string();
        for part in ["t 1.0.0", tool.sha256, &sha256_hex(&archive)] {
            assert!(text.contains(part), "{text}");
        }
        assert!(folders(tools.path()).is_empty());
    }

    /// Nor what a process that ended while it unpacked left: it goes with the next download.
    #[tokio::test]
    async fn a_download_that_breaks_off_is_never_used() {
        let archive = zip_of(&[PROGRAM]);
        let mut half = ok(&archive);
        half.truncate(half.len() - archive.len() / 2);
        let huge = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", 1_u64 << 40);
        let server = Server::start(vec![
            ("/half.zip", half),
            ("/huge.zip", huge.into_bytes()),
            ("/t.zip", ok(&archive)),
        ])
        .await;
        let tools = tempfile::tempdir().unwrap();
        for (path, reason) in [
            ("/half.zip", Reason::BrokenOff),
            ("/huge.zip", Reason::TooLarge),
            ("/gone.zip", Reason::Refused),
        ] {
            let tool = tool("1.0.0", server.url(path), &archive);
            let error = server.bring(tool, tools.path()).await.unwrap_err();
            assert_eq!(error.reason, reason, "{error}");
            assert!(folders(tools.path()).is_empty());
        }

        let left = tools.path().join("t").join(format!("{NEW}crashed"));
        fs::create_dir(&left).unwrap();
        fs::write(left.join("tool.exe"), "the pro").unwrap();
        let tool = tool("1.0.0", server.url("/t.zip"), &archive);
        let held = server.bring(tool, tools.path()).await.unwrap();
        assert_eq!(read(held.dir(), PROGRAM.0), PROGRAM.1);
        assert_eq!(folders(tools.path()), ["1.0.0"]);
    }

    #[tokio::test]
    async fn without_a_network_or_when_blocked_the_error_says_so() {
        let archive = zip_of(&[PROGRAM]);
        let tools = tempfile::tempdir().unwrap();
        let elsewhere = "HTTP/1.1 302 Found\r\nLocation: http://localhost:1/t.zip\r\n\
                         Content-Length: 0\r\n\r\n";
        let server = Server::start(vec![
            (
                "/403.zip",
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_vec(),
            ),
            ("/moved.zip", elsewhere.into()),
            ("/t.zip", ok(&archive)),
        ])
        .await;
        for path in ["/403.zip", "/moved.zip"] {
            let tool = tool("1.0.0", server.url(path), &archive);
            let error = server.bring(tool, tools.path()).await.unwrap_err();
            assert_eq!(error.reason, Reason::Blocked, "{error}");
            assert!(error.to_string().contains("allow 127.0.0.1"), "{error}");
        }
        // As a release asks: never over plain HTTP, and what answers must prove who it is.
        let asked = server.asked();
        let plain = tool("1.0.0", server.url("/t.zip"), &archive);
        let error = bring(&plain, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::Blocked, "{error}");
        assert_eq!(server.asked(), asked);
        let in_its_place = tool(
            "1.0.0",
            format!("https://{}/t.zip", server.address),
            &archive,
        );
        let error = bring(&in_its_place, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::Blocked, "{error}");

        // Nothing listens there any more.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let unreachable = tool("1.0.0", format!("https://{address}/t.zip"), &archive);
        let error = bring(&unreachable, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::NoNetwork, "{error}");
        assert!(error.to_string().contains("connection"), "{error}");
        assert!(folders(tools.path()).is_empty());
    }

    #[test]
    fn a_full_disk_is_told_apart_from_a_folder_that_cannot_be_written() {
        let path = Path::new("tools");
        for (kind, reason) in [
            (ErrorKind::StorageFull, Reason::NoSpace),
            (ErrorKind::QuotaExceeded, Reason::NoSpace),
            (ErrorKind::PermissionDenied, Reason::NotWritable),
        ] {
            assert_eq!(write_failed(kind.into(), path).reason, reason);
        }
    }

    #[tokio::test]
    async fn two_agents_that_start_at_once_download_a_tool_once() {
        let archive = zip_of(&[PROGRAM]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tools = tempfile::tempdir().unwrap();
        let tool = tool("1.0.0", server.url("/t.zip"), &archive);
        let (one, two) = tokio::join!(
            server.bring(tool, tools.path()),
            server.bring(tool, tools.path())
        );
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_eq!(one.dir(), two.dir());
        assert_eq!(read(two.dir(), PROGRAM.0), PROGRAM.1);
        assert_eq!(server.asked(), 1);
        assert_eq!(folders(tools.path()), ["1.0.0"]);
    }

    #[tokio::test]
    async fn an_older_version_goes_only_once_no_step_uses_it() {
        let (old, new) = (zip_of(&[("tool.exe", "9")]), zip_of(&[("tool.exe", "10")]));
        let server = Server::start(vec![("/9.zip", ok(&old)), ("/10.zip", ok(&new))]).await;
        let tools = tempfile::tempdir().unwrap();
        let tools = tools.path();
        let nine = tool("1.9.0", server.url("/9.zip"), &old);
        let step = server.bring(nine, tools).await.unwrap();
        let another_step = hold("t", "1.9.0", tools).unwrap().unwrap();
        let ten = tool("1.10.0", server.url("/10.zip"), &new);
        drop(server.bring(ten, tools).await.unwrap());

        let kept = Older {
            removed: Vec::new(),
            kept: vec![("1.9.0".to_owned(), "in use".to_owned())],
        };
        assert_eq!(remove_older("t", "1.10.0", tools).unwrap(), kept);
        drop(step);
        assert_eq!(remove_older("t", "1.10.0", tools).unwrap(), kept);
        assert_eq!(read(another_step.dir(), "tool.exe"), "9");
        drop(another_step);

        // An agent still on the earlier release leaves the newer version alone.
        let nothing = Older::default();
        assert_eq!(remove_older("t", "1.9.0", tools).unwrap(), nothing);
        // While another process brings a version, nothing is removed.
        let busy = Place::new("t", tools).try_lock().unwrap().unwrap();
        assert_eq!(remove_older("t", "1.10.0", tools).unwrap(), nothing);
        drop(busy);
        assert_eq!(folders(tools), ["1.10.0", "1.9.0"]);

        let removed = remove_older("t", "1.10.0", tools).unwrap();
        assert_eq!(removed.removed, ["1.9.0"]);
        assert_eq!(folders(tools), ["1.10.0"]);
        assert!(hold("t", "1.9.0", tools).unwrap().is_none());
    }

    /// As an owner's own, in a `tools` folder that was there beside the program, or one put there
    /// to be taken for a brought version. An upgrade doesn't remove it either.
    #[tokio::test]
    async fn a_folder_proofkin_didnt_make_is_never_taken_for_a_version_it_brought() {
        let archive = zip_of(&[PROGRAM]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tools = tempfile::tempdir().unwrap();
        let planted = tools.path().join("t").join("1.0.0");
        fs::create_dir_all(&planted).unwrap();
        fs::write(planted.join(PROGRAM.0), "another program").unwrap();

        assert!(!is_there("t", "1.0.0", tools.path()));
        assert!(hold("t", "1.0.0", tools.path()).unwrap().is_none());
        let tool = tool("1.0.0", server.url("/t.zip"), &archive);
        let error = server.bring(tool, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::NotWritable, "{error}");
        let shown = planted.display().to_string();
        assert!(error.to_string().contains(&shown), "{error}");
        assert_eq!(server.asked(), 0);
        let removed = remove_older("t", "2.0.0", tools.path()).unwrap();
        assert_eq!(removed, Older::default());
        assert_eq!(read(&planted, PROGRAM.0), "another program");

        fs::remove_dir_all(&planted).unwrap();
        let held = server.bring(tool, tools.path()).await.unwrap();
        assert_eq!(read(held.dir(), PROGRAM.0), PROGRAM.1);
        assert!(is_there("t", "1.0.0", tools.path()));
    }

    /// Nothing is downloaded for it, nor locked, unpacked or removed where it leads.
    #[tokio::test]
    async fn a_link_in_the_place_of_a_tools_folder_leads_nothing_elsewhere() {
        use crate::llm::policy::tests::link_dir;
        let archive = zip_of(&[PROGRAM]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tool = tool("1.0.0", server.url("/t.zip"), &archive);
        let elsewhere = tempfile::tempdir().unwrap();
        for name in ["1.0.0", "0.9.0", ".new-left"] {
            fs::create_dir(elsewhere.path().join(name)).unwrap();
        }
        for lock in ["1.0.0.lock", "0.9.0.lock"] {
            fs::write(elsewhere.path().join(lock), "").unwrap();
        }

        let tools = tempfile::tempdir().unwrap();
        link_dir(elsewhere.path(), &tools.path().join("t"));
        let versions = tempfile::tempdir().unwrap();
        fs::create_dir(versions.path().join("t")).unwrap();
        fs::write(versions.path().join("t").join("1.0.0.lock"), "").unwrap();
        let version = versions.path().join("t").join("1.0.0");
        link_dir(&elsewhere.path().join("1.0.0"), &version);
        for tools in [tools.path(), versions.path()] {
            assert!(hold("t", "1.0.0", tools).unwrap().is_none());
            let error = server.bring(tool, tools).await.unwrap_err();
            assert_eq!(error.reason, Reason::NotWritable, "{error}");
            assert!(error.to_string().contains("is a link"), "{error}");
            let removed = remove_older("t", "1.0.0", tools).unwrap();
            assert_eq!(removed, Older::default());
        }
        assert_eq!(server.asked(), 0);
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 5);
    }

    /// Nor does one in the place of a lock: no file is made or locked where it leads.
    #[tokio::test]
    async fn a_link_in_the_place_of_a_lock_leads_nothing_elsewhere() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as link_file;

        use crate::llm::policy::tests::link_dir;
        let archive = zip_of(&[PROGRAM]);
        let server = Server::start(vec![("/t.zip", ok(&archive))]).await;
        let tool = tool("1.0.0", server.url("/t.zip"), &archive);
        let elsewhere = tempfile::tempdir().unwrap();
        let (made, missing) = (elsewhere.path().join("made"), elsewhere.path().join("new"));
        fs::write(&made, "").unwrap();
        // Windows lets only some users link to a file, and all to a folder.
        let link = |to: &Path, at: PathBuf| match link_file(to, &at) {
            Err(_) if cfg!(windows) => link_dir(elsewhere.path(), &at),
            linked => linked.unwrap(),
        };

        let tools = tempfile::tempdir().unwrap();
        let place = tools.path().join("t");
        fs::create_dir_all(place.join("1.0.0")).unwrap();
        link(&made, place.join("1.0.0.lock"));
        assert!(!is_there("t", "1.0.0", tools.path()));
        assert!(hold("t", "1.0.0", tools.path()).unwrap().is_none());

        let tools = tempfile::tempdir().unwrap();
        let place = tools.path().join("t");
        fs::create_dir(&place).unwrap();
        link(&missing, place.join(".lock"));
        let error = server.bring(tool, tools.path()).await.unwrap_err();
        assert_eq!(error.reason, Reason::NotWritable, "{error}");
        assert!(error.to_string().contains("is a link"), "{error}");
        assert!(remove_older("t", "2.0.0", tools.path()).is_err());
        assert!(!missing.exists());
        assert_eq!(server.asked(), 0);
    }

    #[test]
    fn an_archive_entry_that_could_leave_the_folder_is_refused() {
        let unpacked = |archive: &[u8], limits| {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("root");
            fs::create_dir(&root).unwrap();
            let tool = tool("1.0.0", String::new(), archive);
            let done = unpack(archive, &tool, &root, limits);
            assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
            done.map_err(|error| {
                assert_eq!(error.reason, Reason::BadArchive, "{error}");
                error.to_string()
            })
        };
        for name in [
            "../evil",
            "lib/../../evil",
            "..\\evil",
            "/evil",
            "\\evil",
            "\\\\server\\share\\evil",
            "C:\\evil",
            "C:evil",
            "lib/C:/evil",
            "tool.exe:stream",
            "NUL",
            "lib/com1.txt",
            "lib//evil",
            "evil.",
            "evil ",
        ] {
            let error = unpacked(&zip_of(&[PROGRAM, (name, "x")]), UNPACKED).unwrap_err();
            assert!(error.contains(&format!("{name:?}")), "{error}");
        }

        let mut linked = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        linked.add_symlink("link", "../evil", options).unwrap();
        let linked = linked.finish().unwrap().into_inner();
        let error = unpacked(&linked, UNPACKED).unwrap_err();
        assert!(error.contains("\"link\" is a link"), "{error}");

        let archive = zip_of(&[("a", "abc"), ("b", "de")]);
        let limits = |entries, bytes| Limits { entries, bytes };
        unpacked(&archive, limits(2, 5)).unwrap();
        for (limits, what) in [
            (limits(1, 5), "more than 1 entries"),
            (limits(2, 4), "more than 4 bytes"),
        ] {
            let error = unpacked(&archive, limits).unwrap_err();
            assert!(error.contains(what), "{error}");
        }
    }

    /// It isn't unpacked, so it counts for no limit on that.
    #[test]
    fn what_a_zip_has_outside_the_tools_folder_is_skipped_once_its_name_is_checked() {
        let unpacked = |beside: &str| {
            let large = "more than the limit";
            let files = [
                ("docs/all.txt", large),
                (beside, "x"),
                ("bin/t.exe", "tool"),
            ];
            let archive = zip_of(&files);
            let root = tempfile::tempdir().unwrap();
            let tool = Tool {
                folder: Some("bin"),
                ..tool("1.0.0", String::new(), &archive)
            };
            let limits = Limits {
                entries: 3,
                bytes: 4,
            };
            unpack(&archive, &tool, root.path(), limits)?;
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
            Ok::<_, BringError>(read(root.path(), "t.exe"))
        };
        assert_eq!(unpacked("notes.txt").unwrap(), "tool");
        let error = unpacked("../evil").unwrap_err().to_string();
        assert!(error.contains("would leave its folder"), "{error}");
    }

    /// An entry as a tar holds it, whatever its name: [`tar::Builder`] refuses an unsafe one.
    fn tar_entry(kind: tar::EntryType, name: &str, link: &str, content: &[u8]) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(0o755);
        header.set_size(content.len() as u64);
        let old = header.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        old.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_cksum();
        let mut entry = [header.as_bytes(), content].concat();
        entry.resize(entry.len().next_multiple_of(512), 0);
        entry
    }

    pub(crate) fn tar_file(name: &str, content: &str) -> Vec<u8> {
        tar_entry(tar::EntryType::Regular, name, "", content.as_bytes())
    }

    fn gzip(content: &[u8]) -> Vec<u8> {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(content).unwrap();
        gzip.finish().unwrap()
    }

    /// A tar.gz of `entries`, with its end.
    pub(crate) fn tar_gz(entries: &[Vec<u8>]) -> Vec<u8> {
        gzip(&[entries.concat(), vec![0; 1024]].concat())
    }

    /// A portable Python, whose tar.gz holds all of it in `python`.
    fn python(archive: &[u8]) -> Tool {
        Tool {
            archive: "python.tar.gz",
            folder: Some("python"),
            ..tool("3.14.0", String::new(), archive)
        }
    }

    /// Installs `archive` as `tool` in the empty folder `tools`. One that is refused leaves
    /// nothing there, nor beside it.
    fn installed(tool: &Tool, archive: &[u8], tools: &Path, limits: Limits) -> Brought<InUse> {
        let place = Place::new(tool.name, tools);
        fs::create_dir(&place.dir).unwrap();
        let installed = place.install(tool, archive, limits);
        assert_eq!(fs::read_dir(tools).unwrap().count(), 1);
        if installed.is_err() {
            assert_eq!(fs::read_dir(&place.dir).unwrap().count(), 0);
        }
        installed
    }

    /// Why the Python in `archive` is refused as one that can't be unpacked.
    fn refused(archive: &[u8], limits: Limits) -> String {
        let tools = tempfile::tempdir().unwrap();
        let error = installed(&python(archive), archive, tools.path(), limits).unwrap_err();
        assert_eq!(error.reason, Reason::BadArchive, "{error}");
        error.to_string()
    }

    #[test]
    fn a_tar_gz_with_a_portable_python_is_installed_from_its_folder() {
        // Longer than a tar's header holds.
        let long = format!("Lib/site-packages/{}/a.py", "long".repeat(30));
        let named = format!("python/{long}\0");
        let archive = tar_gz(&[
            tar_entry(tar::EntryType::Directory, "python/", "", b""),
            tar_entry(tar::EntryType::Directory, "python/DLLs/", "", b""),
            tar_file("python/python.exe", "the program"),
            tar_file("python/LICENSE.txt", "PSF"),
            tar_file("python/Lib/venv/scripts/nt/venvlauncher.exe", "launcher"),
            tar_file("python/Lib/empty.py", ""),
            tar_entry(tar::EntryType::GNULongName, "long", "", named.as_bytes()),
            tar_file("python/Lib/cut", "long"),
            tar_file("other/b.txt", "b"),
        ]);
        let tools = tempfile::tempdir().unwrap();
        let held = installed(&python(&archive), &archive, tools.path(), UNPACKED).unwrap();
        assert_eq!(held.dir(), tools.path().join("t").join("3.14.0"));
        for (name, content) in [
            ("python.exe", "the program"),
            ("LICENSE.txt", "PSF"),
            ("Lib/venv/scripts/nt/venvlauncher.exe", "launcher"),
            ("Lib/empty.py", ""),
            (&long, "long"),
        ] {
            assert_eq!(read(held.dir(), name), content, "{name}");
        }
        assert!(held.dir().join("DLLs").is_dir());
        assert_eq!(fs::read_dir(held.dir()).unwrap().count(), 4);
        assert!(is_there("t", "3.14.0", tools.path()));
    }

    #[test]
    fn a_tar_gz_with_the_wrong_checksum_is_not_unpacked() {
        let archive = tar_gz(&[tar_file("python/python.exe", "the program")]);
        let tools = tempfile::tempdir().unwrap();
        let other = python(b"another archive");
        let error = installed(&other, &archive, tools.path(), UNPACKED).unwrap_err();
        assert_eq!(error.reason, Reason::WrongChecksum, "{error}");
    }

    #[test]
    fn a_tar_gz_entry_that_could_leave_the_folder_is_refused() {
        let program = tar_file("python/python.exe", "the program");
        for name in [
            "../evil",
            "python/../../evil",
            "python\\..\\..\\evil",
            "/evil",
            "C:\\evil",
            "python/C:/evil",
            "python/python.exe:stream",
            "python/NUL",
            "python//evil",
        ] {
            let error = refused(&tar_gz(&[program.clone(), tar_file(name, "x")]), UNPACKED);
            assert!(error.contains(&format!("{name:?} would leave")), "{error}");
        }
        for (kind, link) in [
            (tar::EntryType::Symlink, "../../evil"),
            (tar::EntryType::Link, "../../evil"),
            (tar::EntryType::Symlink, "python.exe"),
            (tar::EntryType::Fifo, ""),
            (tar::EntryType::Char, ""),
        ] {
            let linked = tar_entry(kind, "python/link", link, b"");
            // What would be written through it.
            let through = tar_file("python/link/evil", "x");
            let error = refused(&tar_gz(&[program.clone(), linked, through]), UNPACKED);
            assert!(error.contains("\"python/link\" is a link"), "{error}");
        }
        let error = refused(&tar_gz(&[program.clone(), program]), UNPACKED);
        assert!(error.contains("\"python/python.exe\""), "{error}");
    }

    #[test]
    fn a_damaged_tar_gz_is_refused() {
        let program = tar_file("python/python.exe", "the program");
        let whole = tar_gz(std::slice::from_ref(&program));
        let mut wrong_sum = whole.clone();
        // The gzip ends with its checksum and its length, each of 4 bytes.
        let sum = wrong_sum.len() - 8;
        wrong_sum[sum] ^= 1;
        let mut wrong_header = program.clone();
        wrong_header[0] = b'P';
        for (archive, what) in [
            (Vec::new(), "nothing"),
            (b"not an archive".to_vec(), "another file"),
            (zip_of(&[("python/python.exe", "the program")]), "a zip"),
            (gzip(&[b'x'; 2048]), "a gzip of another file"),
            (whole[..whole.len() / 2].to_vec(), "half of it"),
            (whole[..whole.len() - 1].to_vec(), "all but a byte"),
            (wrong_sum, "a wrong checksum in the gzip"),
            ([&whole[..], b"more"].concat(), "more after the gzip"),
            (tar_gz(&[wrong_header]), "a wrong checksum in a header"),
            (gzip(&program[..515]), "a file cut short"),
            (gzip(&program), "no end"),
            (gzip(&[&program[..], &[0; 512]].concat()), "half of its end"),
            (
                gzip(&[&program[..], &[0; 1023]].concat()),
                "all but a byte of its end",
            ),
            (
                gzip(&[&program[..], &[0; 1024], &program].concat()),
                "more after the end",
            ),
            (tar_gz(&[]), "no files"),
            (tar_gz(&[tar_file("other/a", "a")]), "none in its folder"),
        ] {
            let tools = tempfile::tempdir().unwrap();
            let done = installed(&python(&archive), &archive, tools.path(), UNPACKED);
            let error = done.expect_err(what);
            assert_eq!(error.reason, Reason::BadArchive, "{what}: {error}");
        }
    }

    #[test]
    fn a_tar_gz_over_a_limit_is_refused() {
        let limits = |entries, bytes| Limits { entries, bytes };
        // What is left out counts too: it is unpacked to get past it.
        for second in ["python/b", "other/b"] {
            let archive = tar_gz(&[tar_file("python/a", "abc"), tar_file(second, "de")]);
            let tools = tempfile::tempdir().unwrap();
            installed(&python(&archive), &archive, tools.path(), limits(2, 5)).unwrap();
            for (limits, what) in [
                (limits(1, 5), "more than 1 entries"),
                (limits(2, 4), "more than 4 bytes"),
            ] {
                let error = refused(&archive, limits);
                assert!(error.contains(what), "{error}");
            }
        }
        // What a folder's entry holds would be read past, and count for no limit.
        for (kind, name) in [
            (tar::EntryType::Directory, "python/lib/"),
            (tar::EntryType::Regular, "python/lib/"),
            (tar::EntryType::Directory, "other"),
        ] {
            let folder = tar_entry(kind, name, "", &[b'x'; 32 * 1024]);
            let error = refused(
                &tar_gz(&[tar_file("python/a", "abc"), folder]),
                limits(2, 3),
            );
            assert!(error.contains("is a folder with content"), "{error}");
        }
        // A long name, and what follows the end, are held in memory.
        let long = vec![b'a'; TAR_HEADERS as usize + 1];
        let long = tar_entry(tar::EntryType::GNULongName, "long", "", &long);
        let file = tar_file("python/a", "abc");
        let padding = vec![0; TAR_HEADERS as usize + 512];
        for archive in [
            tar_gz(&[file.clone(), long, file.clone()]),
            tar_gz(&[file, padding]),
        ] {
            let error = refused(&archive, UNPACKED);
            assert!(error.contains("is too long"), "{error}");
        }
        // This one fills its block, so that only what follows it counts.
        let full = tar_file("python/a", &"a".repeat(512));
        let ends_after = |zeros| gzip(&[&full[..], &vec![0; zeros]].concat());
        let most = TAR_HEADERS as usize;
        let archive = ends_after(most);
        let tools = tempfile::tempdir().unwrap();
        installed(&python(&archive), &archive, tools.path(), UNPACKED).unwrap();
        let error = refused(&ends_after(most + 1), UNPACKED);
        assert!(error.contains("is too long"), "{error}");
    }
}
