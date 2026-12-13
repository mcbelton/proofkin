//! Copies a folder gently, compares the copy with its original, and removes folders following
//! no link (issue #2268): `proofkin setup work-drive` moves a profile's work folders with them.
//!
//! A fast copy starved the boss's web UI on 2026-12-12, so a copy here runs on one thread, at
//! low priority, and pauses while the machine's processors are busy ([`Pace`]). It copies what
//! the copy hasn't got yet and keeps what it has (a file of the same size and modification
//! time), so a copy that stopped goes on where it stopped; and it removes from the copy what
//! the original has no more. The copy is then compared with the original, file by file and byte
//! by byte ([`copy_verified`]), before anything points at it: the original is removed only after
//! that, by the caller. Links are copied as links, never followed, and [`remove_tree`] removes a
//! link, never what it leads to.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::work_folders::plain;

/// How a copy keeps the machine responsive: the machine's own (see [`super::SystemMachine`]),
/// or a test's.
pub trait Pace {
    /// Lowers this thread's processor and disk priority, as far as the OS lets it: whether it
    /// did.
    fn lower_priority(&self) -> bool;
    /// How busy the machine's processors are now, in percent; none when it can't tell.
    fn load(&self) -> Option<u32>;
    /// Waits `duration`, while the machine is busy.
    fn wait(&self, duration: Duration);
}

/// A copy pauses while the processors are at least this busy, in percent.
pub const BUSY_PERCENT: u32 = 80;
/// How long a paused copy waits before it looks at the processors again.
pub const PAUSE: Duration = Duration::from_secs(5);
/// How much of a file a copy reads or writes before it looks at the processors again.
const LOOK_EVERY: u64 = 16 << 20;
/// What it reads and writes at a time.
const CHUNK: usize = 1 << 20;

/// What a copy says as it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// It paused: the processors were this busy, in percent.
    Paused(u32),
    /// It goes on: they are under [`BUSY_PERCENT`] again.
    Resumed,
}

/// What a copy did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Copied {
    /// The files it copied, and their bytes.
    pub files: u64,
    pub bytes: u64,
    /// The files the copy had whole already, from a copy that stopped, which it kept.
    pub kept: u64,
    /// What it removed from the copy because the original has it no more, or it differed.
    pub removed: u64,
    /// How many times it waited [`PAUSE`] for the processors.
    pub waits: u64,
}

impl Copied {
    fn add(&mut self, other: Copied) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.kept += other.kept;
        self.removed += other.removed;
        self.waits += other.waits;
    }
}

/// Copies `from` to `to` ([`mirror`]), then compares the copy with it ([`differences`]): what
/// differs is copied again, once. Fails when the copy can't be made or still differs, leaving
/// `from` as it is. `follow`: whether `from` itself is followed when it is a link (its contents
/// are copied); links in it are always copied as links, pointing where `links` moves their
/// targets.
pub fn copy_verified(
    from: &Path,
    to: &Path,
    follow: bool,
    links: &[(PathBuf, PathBuf)],
    pace: &dyn Pace,
    said: &mut dyn FnMut(Event),
) -> Result<Copied> {
    let mut copied = mirror(from, to, follow, links, pace, said)?;
    let mut differ = differences(from, to, follow, links, pace, said)?;
    if !differ.is_empty() {
        for path in &differ {
            if let Some(parent) = path.parent()
                && let Ok(meta) = fs::symlink_metadata(parent)
                && meta.is_dir()
            {
                writable_folder(parent, &meta)
                    .with_context(|| format!("making {} writable", parent.display()))?;
            }
            remove_tree(path).with_context(|| format!("removing {}", path.display()))?;
            copied.removed += 1;
        }
        copied.add(mirror(from, to, follow, links, pace, said)?);
        differ = differences(from, to, follow, links, pace, said)?;
    }
    if let Some(first) = differ.first() {
        bail!(
            "the copy of {} in {} differs from it at {}{}: the original is as it was",
            from.display(),
            to.display(),
            first.display(),
            match differ.len() {
                1 => String::new(),
                n => format!(" and {} other places", n - 1),
            }
        );
    }
    Ok(copied)
}

/// Makes `to` a copy of `from`: copies what `to` hasn't got, keeps the files it has whole
/// already (the same size and modification time), and removes what `from` has no more. Files
/// keep their modification times and permissions; links are copied as links, pointing where
/// `links` moves their targets (see [`copy_verified`] for `follow`).
pub fn mirror(
    from: &Path,
    to: &Path,
    follow: bool,
    links: &[(PathBuf, PathBuf)],
    pace: &dyn Pace,
    said: &mut dyn FnMut(Event),
) -> Result<Copied> {
    let meta = top(from, follow)?;
    let mut walk = Walk::new(links, pace, said);
    walk.entry(from, to, &meta)?;
    Ok(walk.copied)
}

/// Where `to` differs from a copy of `from` (see [`mirror`]): what is missing or extra, of
/// another kind, a link that leads elsewhere, or a file of other bytes, each by its path in
/// `to`. It reads both whole, pausing as a copy does.
pub fn differences(
    from: &Path,
    to: &Path,
    follow: bool,
    links: &[(PathBuf, PathBuf)],
    pace: &dyn Pace,
    said: &mut dyn FnMut(Event),
) -> Result<Vec<PathBuf>> {
    let meta = top(from, follow)?;
    let mut walk = Walk::new(links, pace, said);
    let mut found = Vec::new();
    walk.compare(from, to, &meta, &mut found)?;
    Ok(found)
}

/// What of `from` its copy `to` hasn't got as `from` has it, by its path in `to`: as
/// [`differences`] finds it, though what `to` holds more is no difference. Removing `from`
/// loses nothing when there is none; and nothing of `to` changes to find out.
pub fn not_in_copy(
    from: &Path,
    to: &Path,
    links: &[(PathBuf, PathBuf)],
    pace: &dyn Pace,
    said: &mut dyn FnMut(Event),
) -> Result<Vec<PathBuf>> {
    let meta = top(from, false)?;
    let mut walk = Walk::new(links, pace, said);
    walk.one_way = true;
    let mut found = Vec::new();
    walk.compare(from, to, &meta, &mut found)?;
    Ok(found)
}

/// Removes the folder, file or link at `path`, if it is there, with all a folder holds,
/// following no link: a link goes, never what it leads to. It clears the read-only marks it
/// meets (git and Go mark their files read-only), and on Unix lets itself empty a folder that
/// is read-only.
pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if meta.file_type().is_symlink() {
        // A link to a folder, or a junction, goes as a folder on Windows: only the link.
        return fs::remove_file(path).or_else(|_| fs::remove_dir(path));
    }
    if meta.is_dir() {
        writable_folder(path, &meta)?;
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
        return fs::remove_dir(path);
    }
    if cfg!(windows) {
        clear_read_only(path, &meta)?;
    }
    fs::remove_file(path)
}

/// The metadata of `from`, followed when it is a link and `follow`.
fn top(from: &Path, follow: bool) -> Result<Metadata> {
    let meta = match follow {
        true => fs::metadata(from),
        false => fs::symlink_metadata(from),
    };
    meta.with_context(|| format!("reading {}", from.display()))
}

/// The names in folder `dir`, sorted.
fn names(dir: &Path) -> Result<Vec<OsString>> {
    let mut names = fs::read_dir(dir)
        .and_then(|read| {
            read.map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<Vec<_>>>()
        })
        .with_context(|| format!("reading {}", dir.display()))?;
    names.sort();
    Ok(names)
}

/// Whether two names in a folder are the same one: in any case where the file system ignores
/// it (Windows and macOS).
fn same_name(a: &OsStr, b: &OsStr) -> bool {
    match cfg!(any(windows, target_os = "macos")) {
        true => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
        false => a == b,
    }
}

fn has(names: &[OsString], name: &OsStr) -> bool {
    names.iter().any(|known| same_name(known, name))
}

/// Where a link to `target` points once `links` moved it: into the second folder of the first
/// pair whose first folder holds it, else where it pointed.
fn moved_target(target: &Path, links: &[(PathBuf, PathBuf)]) -> PathBuf {
    let target = plain(target);
    links
        .iter()
        .find_map(|(from, to)| crate::work_dir::rebase(&target, from, to))
        .unwrap_or(target)
}

/// Whether two links lead to the same place, as this machine compares paths: on Windows in any
/// case, and with `/` as `\`.
fn same_target(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| {
        let text = plain(path).to_string_lossy().into_owned();
        match cfg!(windows) {
            true => text.to_lowercase().replace('/', r"\"),
            false => text,
        }
    };
    text(a) == text(b)
}

/// A walk over a folder that copies or compares it, pausing while the processors are busy.
struct Walk<'a> {
    links: &'a [(PathBuf, PathBuf)],
    pace: &'a dyn Pace,
    said: &'a mut dyn FnMut(Event),
    copied: Copied,
    /// Bytes read or written since it last looked at the processors.
    since: u64,
    buffer: Vec<u8>,
    other: Vec<u8>,
    /// Comparing, whether what the copy holds more is no difference.
    one_way: bool,
}

impl<'a> Walk<'a> {
    fn new(
        links: &'a [(PathBuf, PathBuf)],
        pace: &'a dyn Pace,
        said: &'a mut dyn FnMut(Event),
    ) -> Self {
        Self {
            links,
            pace,
            said,
            copied: Copied::default(),
            since: 0,
            buffer: Vec::new(),
            other: Vec::new(),
            one_way: false,
        }
    }

    /// Waits while the processors are at least [`BUSY_PERCENT`] busy.
    fn breathe(&mut self) {
        self.since = 0;
        let Some(mut load) = self.pace.load() else {
            return;
        };
        if load < BUSY_PERCENT {
            return;
        }
        (self.said)(Event::Paused(load));
        while load >= BUSY_PERCENT {
            self.pace.wait(PAUSE);
            self.copied.waits += 1;
            match self.pace.load() {
                Some(now) => load = now,
                None => break,
            }
        }
        (self.said)(Event::Resumed);
    }

    /// Counts `bytes` read or written, and looks at the processors every [`LOOK_EVERY`].
    fn moved(&mut self, bytes: usize) {
        self.since += bytes as u64;
        if self.since >= LOOK_EVERY {
            self.breathe();
        }
    }

    fn entry(&mut self, from: &Path, to: &Path, meta: &Metadata) -> Result<()> {
        if meta.file_type().is_symlink() {
            self.link(from, to, meta)
        } else if meta.is_dir() {
            self.folder(from, to, meta)
        } else {
            self.file(from, to, meta)
        }
    }

    fn link(&mut self, from: &Path, to: &Path, meta: &Metadata) -> Result<()> {
        let target =
            fs::read_link(from).with_context(|| format!("reading the link {}", from.display()))?;
        let target = moved_target(&target, self.links);
        if fs::read_link(to).is_ok_and(|there| same_target(&there, &target)) {
            return Ok(());
        }
        remove_tree(to).with_context(|| format!("removing {}", to.display()))?;
        make_link(&target, to, is_folder_link(meta)).with_context(|| {
            format!(
                "making the link {} to {}{}",
                to.display(),
                target.display(),
                if cfg!(windows) {
                    " (Windows makes symbolic links with Developer Mode on, or elevated)"
                } else {
                    ""
                }
            )
        })
    }

    fn folder(&mut self, from: &Path, to: &Path, meta: &Metadata) -> Result<()> {
        match fs::symlink_metadata(to) {
            Ok(there) if there.is_dir() => writable_folder(to, &there)
                .with_context(|| format!("making {} writable", to.display()))?,
            Ok(_) => {
                remove_tree(to).with_context(|| format!("removing {}", to.display()))?;
                fs::create_dir(to).with_context(|| format!("making {}", to.display()))?;
            }
            // Under a file, Unix says it is no folder (ENOTDIR) where Windows says it isn't
            // there: either way it isn't, and making it says why it can't be.
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                fs::create_dir(to).with_context(|| format!("making {}", to.display()))?;
            }
            Err(error) => return Err(error).with_context(|| format!("reading {}", to.display())),
        }
        let names = names(from)?;
        for name in &names {
            let (from, to) = (from.join(name), to.join(name));
            let meta = fs::symlink_metadata(&from)
                .with_context(|| format!("reading {}", from.display()))?;
            self.entry(&from, &to, &meta)?;
        }
        for name in self::names(to)? {
            if !has(&names, &name) {
                let extra = to.join(&name);
                remove_tree(&extra).with_context(|| format!("removing {}", extra.display()))?;
                self.copied.removed += 1;
            }
        }
        fs::set_permissions(to, meta.permissions())
            .with_context(|| format!("setting the permissions of {}", to.display()))
    }

    fn file(&mut self, from: &Path, to: &Path, meta: &Metadata) -> Result<()> {
        let modified = meta.modified().ok();
        if let Ok(there) = fs::symlink_metadata(to) {
            let whole = there.is_file()
                && there.len() == meta.len()
                && modified.is_some()
                && there.modified().ok() == modified;
            if whole {
                self.copied.kept += 1;
                return Ok(());
            }
            remove_tree(to).with_context(|| format!("removing {}", to.display()))?;
        }
        self.breathe();
        let mut source = File::open(from).with_context(|| format!("opening {}", from.display()))?;
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)
            .with_context(|| format!("making {}", to.display()))?;
        self.buffer.resize(CHUNK, 0);
        loop {
            let read = match source.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("reading {}", from.display()));
                }
            };
            copy.write_all(&self.buffer[..read])
                .with_context(|| format!("writing {}", to.display()))?;
            self.copied.bytes += read as u64;
            self.moved(read);
        }
        // Git's index and builds go by modification times: the copy keeps them.
        if let Some(modified) = modified {
            copy.set_modified(modified)
                .with_context(|| format!("setting the time of {}", to.display()))?;
        }
        drop(copy);
        fs::set_permissions(to, meta.permissions())
            .with_context(|| format!("setting the permissions of {}", to.display()))?;
        self.copied.files += 1;
        Ok(())
    }

    fn compare(
        &mut self,
        from: &Path,
        to: &Path,
        meta: &Metadata,
        found: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let Ok(there) = fs::symlink_metadata(to) else {
            found.push(to.to_path_buf());
            return Ok(());
        };
        if meta.file_type().is_symlink() {
            let target = fs::read_link(from)
                .with_context(|| format!("reading the link {}", from.display()))?;
            let target = moved_target(&target, self.links);
            let same = there.file_type().is_symlink()
                && fs::read_link(to).is_ok_and(|there| same_target(&there, &target));
            if !same {
                found.push(to.to_path_buf());
            }
            return Ok(());
        }
        if meta.is_dir() {
            if !there.is_dir() {
                found.push(to.to_path_buf());
                return Ok(());
            }
            let names = names(from)?;
            for name in &names {
                let (from, to) = (from.join(name), to.join(name));
                let meta = fs::symlink_metadata(&from)
                    .with_context(|| format!("reading {}", from.display()))?;
                self.compare(&from, &to, &meta, found)?;
            }
            if !self.one_way {
                for name in self::names(to)? {
                    if !has(&names, &name) {
                        found.push(to.join(name));
                    }
                }
            }
            return Ok(());
        }
        if !there.is_file() || there.len() != meta.len() || !self.same_bytes(from, to)? {
            found.push(to.to_path_buf());
        }
        Ok(())
    }

    /// Whether files `a` and `b`, of the same size, hold the same bytes.
    fn same_bytes(&mut self, a: &Path, b: &Path) -> Result<bool> {
        let mut a_file = File::open(a).with_context(|| format!("opening {}", a.display()))?;
        let mut b_file = File::open(b).with_context(|| format!("opening {}", b.display()))?;
        self.buffer.resize(CHUNK, 0);
        self.other.resize(CHUNK, 0);
        loop {
            let read = fill(&mut a_file, &mut self.buffer)
                .with_context(|| format!("reading {}", a.display()))?;
            let other = fill(&mut b_file, &mut self.other)
                .with_context(|| format!("reading {}", b.display()))?;
            if read != other || self.buffer[..read] != self.other[..other] {
                return Ok(false);
            }
            if read == 0 {
                return Ok(true);
            }
            self.moved(read * 2);
        }
    }
}

/// Reads from `file` until `buffer` is full or the file ends: how much it read.
fn fill(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// Clears the read-only mark of `path` (Windows won't remove such a file or write over it).
fn clear_read_only(path: &Path, meta: &Metadata) -> std::io::Result<()> {
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        // Only on Windows, where it clears the read-only attribute and gives no one more access.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Lets its owner write in folder `path`, so a copy can go on in it or it can be emptied:
/// Go makes its module cache's folders read-only.
#[cfg(unix)]
fn writable_folder(path: &Path, meta: &Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700))?;
    }
    Ok(())
}

/// Windows lets anyone who may write in a folder marked read-only write in it.
#[cfg(not(unix))]
fn writable_folder(_path: &Path, _meta: &Metadata) -> std::io::Result<()> {
    Ok(())
}

/// Whether the link `meta` describes is a folder's (Windows keeps the two kinds apart).
#[cfg(windows)]
fn is_folder_link(meta: &Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt;
    meta.file_type().is_symlink_dir()
}

#[cfg(not(windows))]
fn is_folder_link(_meta: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path, _folder: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// A folder's link to a place on this machine is made a junction, which needs no privilege;
/// other links are symbolic links.
#[cfg(windows)]
fn make_link(target: &Path, link: &Path, folder: bool) -> std::io::Result<()> {
    if !folder {
        return std::os::windows::fs::symlink_file(target, link);
    }
    let local = target.is_absolute() && !target.to_string_lossy().starts_with(r"\\");
    match local {
        true => junction(target, link),
        false => std::os::windows::fs::symlink_dir(target, link),
    }
}

#[cfg(not(any(unix, windows)))]
fn make_link(_target: &Path, _link: &Path, _folder: bool) -> std::io::Result<()> {
    Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "links can't be made on this OS",
    ))
}

/// Makes `link` a junction to the folder `target`, an absolute path on this machine: a mount
/// point reparse point, as `mklink /J` makes. Windows reads the target as it is written, so it
/// is written whole first, with `\` between its names (`C:\a\b/c` leads nowhere).
#[cfg(windows)]
pub(crate) fn junction(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let too_long =
        || std::io::Error::new(ErrorKind::InvalidInput, "the junction's target is too long");
    let print: Vec<u16> = std::path::absolute(plain(target))?
        .as_os_str()
        .encode_wide()
        .collect();
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(print.iter().copied())
        .collect();
    let length = |units: usize| u16::try_from(units * 2).map_err(|_| too_long());
    // The names' offsets and lengths (four u16s), then the names, each ending in a NUL.
    let data = length(4 + substitute.len() + 1 + print.len() + 1)?;
    let mut buffer: Vec<u8> = Vec::with_capacity(8 + usize::from(data));
    buffer.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend(data.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(length(substitute.len())?.to_le_bytes());
    buffer.extend(length(substitute.len() + 1)?.to_le_bytes());
    buffer.extend(length(print.len())?.to_le_bytes());
    for unit in substitute.iter().chain(&[0]).chain(&print).chain(&[0]) {
        buffer.extend(unit.to_le_bytes());
    }
    let size = u32::try_from(buffer.len()).map_err(|_| too_long())?;

    fs::create_dir(link)?;
    let made = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)
        .and_then(|folder| {
            let mut returned = 0u32;
            // SAFETY: the handle is the open folder's; the buffer is a whole mount point
            // REPARSE_DATA_BUFFER of `size` bytes, and `returned` is writable.
            let done = unsafe {
                DeviceIoControl(
                    folder.as_raw_handle(),
                    FSCTL_SET_REPARSE_POINT,
                    buffer.as_ptr().cast(),
                    size,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            match done {
                0 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            }
        });
    if made.is_err() {
        let _ = fs::remove_dir(link);
    }
    made
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::*;

    /// A test's pace: the loads it reads in turn (then 10%), and the waits it was asked for.
    #[derive(Default)]
    pub(crate) struct FakePace {
        pub loads: RefCell<VecDeque<u32>>,
        pub waits: RefCell<Vec<Duration>>,
        pub lowered: RefCell<bool>,
        /// Called at each wait, to see what the copy holds while it pauses.
        pub at_wait: RefCell<Option<Box<dyn FnMut()>>>,
    }

    impl FakePace {
        pub(crate) fn with_loads(loads: &[u32]) -> Self {
            Self {
                loads: RefCell::new(loads.iter().copied().collect()),
                ..Self::default()
            }
        }
    }

    impl Pace for FakePace {
        fn lower_priority(&self) -> bool {
            *self.lowered.borrow_mut() = true;
            true
        }

        fn load(&self) -> Option<u32> {
            Some(self.loads.borrow_mut().pop_front().unwrap_or(10))
        }

        fn wait(&self, duration: Duration) {
            self.waits.borrow_mut().push(duration);
            if let Some(at_wait) = self.at_wait.borrow_mut().as_mut() {
                at_wait();
            }
        }
    }

    /// Links folder `link` to `target` (on Windows a junction, which needs no privilege).
    pub(crate) fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        junction(target, link).unwrap();
    }

    /// A folder to copy: files at two depths, an empty folder, a read-only file, a file larger
    /// than a look at the processors, and a link to a folder of its own.
    fn tree(root: &Path) {
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        fs::write(root.join("src/deep/b.rs"), "fn main() {}\n").unwrap();
        let big: Vec<u8> = (0..(LOOK_EVERY + 1234)).map(|n| (n % 251) as u8).collect();
        fs::write(root.join("src/big.bin"), &big).unwrap();
        let locked = root.join("src/locked.pack");
        fs::write(&locked, "packed").unwrap();
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&locked, permissions).unwrap();
        link_folder(&root.join("src/deep"), &root.join("deep-link"));
    }

    fn quiet() -> impl FnMut(Event) {
        |_| {}
    }

    /// #2268: a copy pauses while the processors are busy, before it writes anything more, and
    /// goes on once they aren't; the copy it makes is whole: the same files, bytes,
    /// modification times and read-only marks, with a link inside copied as a link to the same
    /// place in the copy.
    #[test]
    fn a_copy_pauses_while_the_processors_are_busy_and_copies_everything_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        tree(&from);
        // Busy as it starts, twice; then calm.
        let pace = FakePace::with_loads(&[95, 91, 30]);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let at_wait = {
            let (to, seen) = (to.clone(), seen.clone());
            move || seen.borrow_mut().push(to.join("a.txt").exists())
        };
        *pace.at_wait.borrow_mut() = Some(Box::new(at_wait));
        let mut events = Vec::new();
        let links = [(from.clone(), to.clone())];
        let copied =
            copy_verified(&from, &to, true, &links, &pace, &mut |e| events.push(e)).unwrap();

        assert_eq!(*pace.waits.borrow(), [PAUSE, PAUSE]);
        assert_eq!(
            *seen.borrow(),
            [false, false],
            "nothing was written while it paused"
        );
        assert_eq!(events[..2], [Event::Paused(95), Event::Resumed]);
        assert_eq!(copied.waits, 2);
        assert_eq!(copied.files, 4);
        assert_eq!(copied.kept, 0);
        assert!(copied.bytes > LOOK_EVERY);
        for file in ["a.txt", "src/deep/b.rs", "src/big.bin", "src/locked.pack"] {
            assert_eq!(
                fs::read(from.join(file)).unwrap(),
                fs::read(to.join(file)).unwrap()
            );
            let (a, b) = (
                fs::metadata(from.join(file)).unwrap(),
                fs::metadata(to.join(file)).unwrap(),
            );
            assert_eq!(a.modified().unwrap(), b.modified().unwrap(), "{file}");
            assert_eq!(
                a.permissions().readonly(),
                b.permissions().readonly(),
                "{file}"
            );
        }
        assert!(to.join("empty").is_dir());
        let link = to.join("deep-link");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let target = fs::read_link(&link).unwrap();
        assert!(
            same_target(&target, &to.join("src/deep")),
            "{}",
            target.display()
        );
        assert_eq!(
            fs::read_to_string(link.join("b.rs")).unwrap(),
            "fn main() {}\n",
            "the link leads into the copy"
        );
        let differ = differences(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        assert!(differ.is_empty(), "{differ:?}");
    }

    /// #2268: a copy that stopped goes on where it stopped: the files the copy has whole stay
    /// as they are, a file it was writing is written again, one it hadn't got to is copied,
    /// and what the original has no more goes; then the copy is whole.
    #[test]
    fn a_copy_that_stopped_goes_on_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        tree(&from);
        let pace = FakePace::default();
        let links = [(from.clone(), to.clone())];
        mirror(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        // As a copy that stopped leaves it: one file half written, one not copied yet, and a
        // file the original has removed since.
        fs::write(to.join("src/deep/b.rs"), "fn ma").unwrap();
        remove_tree(&to.join("a.txt")).unwrap();
        fs::write(to.join("stale.tmp"), "gone from the original").unwrap();

        let copied = copy_verified(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        assert_eq!(copied.files, 2, "{copied:?}");
        assert_eq!(copied.kept, 2, "{copied:?}");
        assert_eq!(copied.removed, 1, "{copied:?}");
        assert_eq!(fs::read_to_string(to.join("a.txt")).unwrap(), "one\n");
        assert_eq!(
            fs::read_to_string(to.join("src/deep/b.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert!(!to.join("stale.tmp").exists());
    }

    /// #2268: comparing a copy with its original reads every byte: a file of the same size and
    /// time but other bytes differs, and so do one missing and one extra; copying it verified
    /// copies such a file again. A copy that can't be made fails, leaving the original as it
    /// was.
    #[test]
    fn a_copy_is_compared_byte_by_byte_and_what_differs_is_copied_again() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        tree(&from);
        let pace = FakePace::default();
        let links = [(from.clone(), to.clone())];
        mirror(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        let file = to.join("src/deep/b.rs");
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "fn evil() {}\n").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(time)
            .unwrap();
        fs::write(to.join("extra.txt"), "x").unwrap();
        remove_tree(&to.join("empty")).unwrap();
        let mut differ = differences(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        differ.sort();
        assert_eq!(
            differ,
            [to.join("empty"), to.join("extra.txt"), file.clone()]
        );

        // A plain mirror keeps the changed file, whose size and time are the original's: the
        // comparison finds it, and it is copied again.
        let copied = copy_verified(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "fn main() {}\n");
        assert!(copied.removed >= 2, "{copied:?}");
        let differ = differences(&from, &to, true, &links, &pace, &mut quiet()).unwrap();
        assert!(differ.is_empty(), "{differ:?}");

        // Its place is taken by a file, so its folder can't be made.
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, "a file").unwrap();
        let error = copy_verified(
            &from,
            &blocked.join("to"),
            true,
            &links,
            &pace,
            &mut quiet(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("making"), "{error:#}");
        assert_eq!(fs::read_to_string(from.join("a.txt")).unwrap(), "one\n");
    }

    /// #2268: removing a folder follows no link: a link in it, and the folder itself when it is
    /// a link, go without what they lead to; read-only files go too.
    #[test]
    fn removing_a_folder_follows_no_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        let folder = dir.path().join("folder");
        tree(&folder);
        link_folder(&outside, &folder.join("to-outside"));
        remove_tree(&folder).unwrap();
        assert!(!folder.exists());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );

        let link = dir.path().join("link");
        link_folder(&outside, &link);
        remove_tree(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(outside.join("keep.txt").is_file());
    }
}
