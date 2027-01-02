//! The machine's own facts for [`super::OsFacts`]: its environment, its file system's links and
//! volumes, the tools fsutil, mdutil and tmutil, and its process list. Each is one thin call;
//! what it means is decided in [`super`], whose tests fake these.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Os, OsFacts, ProcessTime, Volume};
use crate::setup::ToolError;

/// The machine this runs on.
pub struct SystemFacts;

impl OsFacts for SystemFacts {
    fn os(&self) -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(target_os = "linux") {
            if in_wsl() { Os::Wsl } else { Os::Linux }
        } else {
            Os::Other
        }
    }

    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    }

    fn real_path(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path)
            .ok()
            .map(|real| super::plain(&real))
    }

    fn volume(&self, path: &Path) -> Option<Volume> {
        volume(path)
    }

    fn windows_folder(&self) -> Option<PathBuf> {
        crate::work_drive::windows_folder()
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<String, ToolError> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => ToolError::Missing,
                _ => ToolError::Failed(e.to_string()),
            })?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() {
            return Ok(stdout);
        }
        let said: Vec<String> = [String::from_utf8_lossy(&out.stderr).into_owned(), stdout]
            .into_iter()
            .filter(|text| !text.trim().is_empty())
            .collect();
        Err(ToolError::Failed(match said.is_empty() {
            true => out.status.to_string(),
            false => said.join("\n"),
        }))
    }

    fn processors(&self) -> Option<u32> {
        crate::resources::processors()
    }

    fn process_times(&self, names: &[&str]) -> Vec<ProcessTime> {
        process_times(names)
    }
}

/// Whether this Linux is WSL's: its kernel is Microsoft's.
fn in_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft"))
}

#[cfg(target_os = "linux")]
fn process_times(names: &[&str]) -> Vec<ProcessTime> {
    // SAFETY: sysconf takes and returns plain numbers.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    super::proc_times(
        Path::new("/proc"),
        names,
        u64::try_from(ticks).unwrap_or(100),
    )
}

#[cfg(windows)]
fn process_times(names: &[&str]) -> Vec<ProcessTime> {
    windows::process_times(names)
}

/// Elsewhere no antivirus's processor time is read.
#[cfg(not(any(target_os = "linux", windows)))]
fn process_times(_names: &[&str]) -> Vec<ProcessTime> {
    Vec::new()
}

#[cfg(windows)]
fn volume(path: &Path) -> Option<Volume> {
    windows::volume(path)
}

#[cfg(target_os = "macos")]
fn volume(path: &Path) -> Option<Volume> {
    use std::os::unix::ffi::OsStrExt;

    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statfs is plain numbers and characters, for which all zeroes is a valid value.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: name is a NUL-terminated path and stat is writable storage for the answer.
    if unsafe { libc::statfs(name.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let text = |chars: &[libc::c_char]| {
        let bytes: Vec<u8> = chars
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Some(Volume {
        root: PathBuf::from(text(&stat.f_mntonname)),
        file_system: Some(text(&stat.f_fstypename)),
        id: None,
    })
}

/// Elsewhere no check needs a folder's volume.
#[cfg(not(any(windows, target_os = "macos")))]
fn volume(_path: &Path) -> Option<Volume> {
    None
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use super::super::{ProcessTime, Volume, matching, plain};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(path: *const u16, volume: *mut u16, length: u32) -> i32;
        fn GetVolumeNameForVolumeMountPointW(root: *const u16, name: *mut u16, length: u32) -> i32;
        fn GetVolumeInformationW(
            root: *const u16,
            name: *mut u16,
            name_length: u32,
            serial: *mut u32,
            component_length: *mut u32,
            flags: *mut u32,
            file_system: *mut u16,
            file_system_length: u32,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            information: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }

    /// The text before the first NUL.
    fn until_nul(wide: &[u16]) -> String {
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..end])
    }

    pub(super) fn volume(path: &Path) -> Option<Volume> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut root = [0u16; 1024];
        // SAFETY: wide is NUL-terminated and root is writable for the length given.
        if unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
            return None;
        }
        let mut file_system = [0u16; 64];
        // SAFETY: root holds the NUL-terminated volume path just written; file_system is
        // writable for the length given; the outputs not wanted may be null.
        let known = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                file_system.as_mut_ptr(),
                file_system.len() as u32,
            )
        } != 0;
        let mut id = [0u16; 64];
        // SAFETY: root is as above, and ends with a backslash; id is writable for the length
        // given.
        let named = unsafe {
            GetVolumeNameForVolumeMountPointW(root.as_ptr(), id.as_mut_ptr(), id.len() as u32)
        } != 0;
        Some(Volume {
            root: plain(&PathBuf::from(until_nul(&root))),
            file_system: known.then(|| until_nul(&file_system)),
            id: named.then(|| until_nul(&id)),
        })
    }

    /// UNICODE_STRING.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UnicodeString {
        length: u16,
        _maximum_length: u16,
        buffer: *const u16,
    }

    /// The start of SYSTEM_PROCESS_INFORMATION, as far as it is read.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessEntry {
        next_entry_offset: u32,
        _number_of_threads: u32,
        _working_set_private_size: i64,
        _hard_fault_count: u32,
        _number_of_threads_high_watermark: u32,
        _cycle_time: u64,
        _create_time: i64,
        user_time: i64,
        kernel_time: i64,
        image_name: UnicodeString,
        _base_priority: i32,
        unique_process_id: usize,
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    /// FILETIME's 100-nanosecond units in a millisecond.
    const PER_MILLISECOND: u64 = 10_000;

    /// The processor time of each process named among `names`, from one look at every
    /// process: Task Manager's, which needs no access to the processes themselves (Defender's
    /// run as SYSTEM, which an unelevated agent can't open).
    pub(super) fn process_times(names: &[&str]) -> Vec<ProcessTime> {
        // u64s keep the entries aligned.
        let mut buffer: Vec<u64> = vec![0; 1 << 16];
        let mut filled = 0;
        for _ in 0..5 {
            let bytes = buffer.len() * size_of::<u64>();
            let mut returned = 0u32;
            // SAFETY: buffer is writable for `bytes` bytes, and returned for a u32.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION,
                    buffer.as_mut_ptr().cast(),
                    u32::try_from(bytes).unwrap_or(u32::MAX),
                    &mut returned,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // Processes may start before the next try: leave room for them.
                let wanted = (returned as usize).max(bytes * 2) + (64 << 10);
                buffer = vec![0; wanted.div_ceil(size_of::<u64>())];
                continue;
            }
            if status >= 0 {
                filled = (returned as usize).min(bytes);
            }
            break;
        }
        let base = buffer.as_ptr().cast::<u8>();
        let mut found = Vec::new();
        let mut offset = 0usize;
        while offset + size_of::<ProcessEntry>() <= filled {
            // SAFETY: the entry lies in the part of the buffer the call filled.
            let entry = unsafe { base.add(offset).cast::<ProcessEntry>().read_unaligned() };
            if let Some(image) = image_name(&entry.image_name, base, filled)
                && let Some(name) = matching(names, &image)
            {
                let times = u64::try_from(entry.user_time)
                    .unwrap_or(0)
                    .saturating_add(u64::try_from(entry.kernel_time).unwrap_or(0));
                found.push(ProcessTime {
                    pid: entry.unique_process_id as u32,
                    name: name.to_owned(),
                    cpu_ms: times / PER_MILLISECOND,
                });
            }
            if entry.next_entry_offset == 0 {
                break;
            }
            offset += entry.next_entry_offset as usize;
        }
        found
    }

    /// A process's image name, where it lies in the `len` bytes the call filled at `base`.
    fn image_name(name: &UnicodeString, base: *const u8, len: usize) -> Option<String> {
        let (start, bytes) = (name.buffer.addr(), usize::from(name.length));
        let inside = start >= base.addr() && start.checked_add(bytes)? <= base.addr() + len;
        if name.buffer.is_null() || !inside || start % 2 != 0 {
            return None;
        }
        // SAFETY: the name's UTF-16 units lie in the filled buffer, aligned.
        let units = unsafe { std::slice::from_raw_parts(name.buffer, bytes / 2) };
        Some(String::from_utf16_lossy(units))
    }
}
