//! The machine `proofkin setup work-drive` changes (see [`super::Machine`]): its commands, run
//! with their arguments as they are and no shell; one elevated process for the steps that need
//! it, so Windows asks once; the copying thread's priority; and how busy the processors are.
//! Tests fake all of it, so no test changes the machine.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::copy::Pace;
use super::{Elevated, Machine, OsCommand};
use crate::setup::ToolError;
use crate::work_folders::{OsFacts, SystemFacts};

/// The machine this runs on.
pub struct SystemMachine {
    pace: SystemPace,
}

impl SystemMachine {
    pub fn new() -> Self {
        Self {
            pace: SystemPace {
                last: Mutex::new(None),
            },
        }
    }
}

impl Default for SystemMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine for SystemMachine {
    fn facts(&self) -> &dyn OsFacts {
        &SystemFacts
    }

    fn run(&self, command: &OsCommand) -> Result<String, ToolError> {
        run(command)
    }

    fn run_elevated(&self, batch: &[Elevated]) -> Result<String, ToolError> {
        elevated(batch)
    }

    fn free_letters(&self) -> Vec<char> {
        free_letters()
    }

    fn drive_root(&self, letter: char) -> PathBuf {
        PathBuf::from(format!("{letter}:\\"))
    }

    fn free_space(&self, path: &Path) -> Option<u64> {
        crate::resources::free_space(path)
    }

    fn windows_folder(&self) -> Option<PathBuf> {
        windows_folder()
    }

    fn pace(&self) -> &dyn Pace {
        &self.pace
    }
}

/// Runs `command` with its arguments as they are, through no shell, with its input on its
/// standard input: what it printed, or why it couldn't run or failed.
pub(crate) fn run(command: &OsCommand) -> Result<String, ToolError> {
    let input = match command.input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    };
    let mut child = Command::new(program_path(&command.program))
        .args(&command.args)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ToolError::Missing,
            _ => ToolError::Failed(e.to_string()),
        })?;
    if let (Some(input), Some(mut stdin)) = (&command.input, child.stdin.take()) {
        // Dropping it closes it: the program reads to its end.
        stdin
            .write_all(input.as_bytes())
            .map_err(|e| ToolError::Failed(format!("writing its input: {e}")))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| ToolError::Failed(e.to_string()))?;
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

/// Where `program` is: on Windows the system's own (System32, as Windows itself says, not the
/// environment, which the account may change), so no other program of its name runs in its
/// place, elevated least of all; on macOS /usr/bin's.
fn program_path(program: &str) -> PathBuf {
    #[cfg(windows)]
    if let Some(system) = windows::folder(windows::Folder::System) {
        let named = |extension: &str| system.join(format!("{program}.{extension}"));
        return ["exe", "com"]
            .into_iter()
            .map(named)
            .find(|path| path.is_file())
            .unwrap_or_else(|| named("exe"));
    }
    #[cfg(target_os = "macos")]
    {
        let path = Path::new("/usr/bin").join(program);
        if path.is_file() {
            return path;
        }
    }
    PathBuf::from(program)
}

/// The Windows folder (SystemRoot), as Windows itself says, not the environment, which the
/// account may change; none elsewhere.
#[cfg(windows)]
pub(crate) fn windows_folder() -> Option<PathBuf> {
    windows::folder(windows::Folder::Windows)
}

#[cfg(not(windows))]
pub(crate) fn windows_folder() -> Option<PathBuf> {
    None
}

/// How busy the processors are, read from the machine's processor times.
struct SystemPace {
    last: Mutex<Option<Reading>>,
}

/// A reading of the processor times: when, the times, and the load since the reading before.
#[derive(Clone, Copy)]
struct Reading {
    at: Instant,
    times: (u64, u64),
    load: Option<u32>,
}

/// Readings closer together than this tell little: the last load stands.
const READ_EVERY: Duration = Duration::from_millis(500);

impl Pace for SystemPace {
    fn lower_priority(&self) -> bool {
        lower_priority()
    }

    fn load(&self) -> Option<u32> {
        let at = Instant::now();
        let times = crate::resources::cpu_times()?;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let load = match *last {
            Some(before) if at.duration_since(before.at) < READ_EVERY => return before.load,
            Some(Reading {
                times: (busy, all), ..
            }) => {
                let spent = times.1.saturating_sub(all);
                let used = times.0.saturating_sub(busy).saturating_mul(100);
                (spent > 0).then(|| u32::try_from((used / spent).min(100)).unwrap_or(100))
            }
            None => None,
        };
        *last = Some(Reading { at, times, load });
        load
    }

    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Windows: this thread's background mode, which lowers its processor, disk and memory
/// priority.
#[cfg(windows)]
fn lower_priority() -> bool {
    windows::background()
}

/// Linux (WSL): this thread's nice value at its lowest priority, and its disk priority idle.
#[cfg(target_os = "linux")]
fn lower_priority() -> bool {
    const IOPRIO_WHO_PROCESS: libc::c_int = 1;
    const IOPRIO_CLASS_IDLE: libc::c_int = 3;
    // SAFETY: both take plain numbers; 0 is the calling thread.
    unsafe {
        let nice = libc::setpriority(libc::PRIO_PROCESS, 0, 19) == 0;
        let disk = libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0,
            IOPRIO_CLASS_IDLE << 13,
        ) == 0;
        nice || disk
    }
}

/// Elsewhere the setup copies nothing.
#[cfg(not(any(windows, target_os = "linux")))]
fn lower_priority() -> bool {
    false
}

#[cfg(windows)]
fn free_letters() -> Vec<char> {
    let used = windows::used_letters();
    ('D'..='Z')
        .filter(|letter| used & (1 << (*letter as u32 - 'A' as u32)) == 0)
        .collect()
}

#[cfg(not(windows))]
fn free_letters() -> Vec<char> {
    Vec::new()
}

/// Does `batch` in one elevated process, this program's hidden `proofkin setup
/// work-drive-elevated`, which runs only the Dev Drive's programs (see
/// [`super::run_elevated_batch`]): Windows asks for elevation once. What it said of each step.
#[cfg(windows)]
fn elevated(batch: &[Elevated]) -> Result<String, ToolError> {
    let failed = |what: &str, e: &dyn std::fmt::Display| ToolError::Failed(format!("{what}: {e}"));
    let encoded = super::encode_batch(batch).map_err(|e| failed("encoding the steps", &e))?;
    let report =
        std::env::temp_dir().join(format!("proofkin-work-drive-{}.json", uuid::Uuid::new_v4()));
    let program = std::env::current_exe().map_err(|e| failed("finding this program", &e))?;
    let parameters = format!(
        "setup work-drive-elevated --report {} {encoded}",
        quote_arg(&report.to_string_lossy())
    );
    let code = windows::run_as_administrator(&program, &parameters)?;
    let said = super::read_report(&report);
    let _ = std::fs::remove_file(&report);
    match (code, said) {
        (0, Ok(said)) => Ok(said),
        (_, Ok(said)) => Err(ToolError::Failed(said)),
        (code, Err(e)) => Err(ToolError::Failed(format!(
            "the elevated steps ended with exit code {code} and left no report: {e:#}"
        ))),
    }
}

#[cfg(not(windows))]
fn elevated(_batch: &[Elevated]) -> Result<String, ToolError> {
    Err(ToolError::Failed(
        "only Windows runs the setup's steps elevated".to_owned(),
    ))
}

/// `arg` as a Windows program reads it from its command line (CommandLineToArgvW): in quotes
/// when it has spaces, tabs or quotes, with the backslashes before a quote doubled.
#[cfg(windows)]
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '"']) {
        return arg.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            c => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(windows)]
mod windows {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use crate::setup::ToolError;

    /// SHELLEXECUTEINFOW.
    #[repr(C)]
    struct ShellExecuteInfo {
        size: u32,
        mask: u32,
        window: *mut c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        instance: *mut c_void,
        id_list: *mut c_void,
        class: *const u16,
        class_key: *mut c_void,
        hot_key: u32,
        icon_or_monitor: *mut c_void,
        process: *mut c_void,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        fn GetLogicalDrives() -> u32;
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }

    /// A folder of Windows' own.
    pub(super) enum Folder {
        /// System32.
        System,
        /// The Windows folder, SystemRoot.
        Windows,
    }

    /// Where `which` is, as Windows itself says.
    pub(super) fn folder(which: Folder) -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let mut buffer = [0u16; 1024];
        let size = buffer.len() as u32;
        // SAFETY: buffer is writable for `size` UTF-16 units; each returns how many it wrote,
        // without the NUL, or 0 when it failed (or the size it needs, when it is larger).
        let written = unsafe {
            match which {
                Folder::System => GetSystemDirectoryW(buffer.as_mut_ptr(), size),
                Folder::Windows => GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), size),
            }
        } as usize;
        (written > 0 && written < buffer.len())
            .then(|| std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..written])))
    }

    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SEE_MASK_NOASYNC: u32 = 0x0000_0100;
    const SW_SHOWNORMAL: i32 = 1;
    const INFINITE: u32 = u32::MAX;
    const WAIT_FAILED: u32 = u32::MAX;
    const ERROR_CANCELLED: i32 = 1223;
    const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    /// Starts `program` with `parameters` as an administrator, which Windows asks the owner
    /// to allow, and waits for it to end: its exit code.
    pub(super) fn run_as_administrator(program: &Path, parameters: &str) -> Result<u32, ToolError> {
        let verb = wide(OsStr::new("runas"));
        let file = wide(program.as_os_str());
        let parameters = wide(OsStr::new(parameters));
        let mut info = ShellExecuteInfo {
            size: size_of::<ShellExecuteInfo>() as u32,
            mask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            window: std::ptr::null_mut(),
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            parameters: parameters.as_ptr(),
            directory: std::ptr::null(),
            show: SW_SHOWNORMAL,
            instance: std::ptr::null_mut(),
            id_list: std::ptr::null_mut(),
            class: std::ptr::null(),
            class_key: std::ptr::null_mut(),
            hot_key: 0,
            icon_or_monitor: std::ptr::null_mut(),
            process: std::ptr::null_mut(),
        };
        // SAFETY: info is a whole SHELLEXECUTEINFOW whose strings are NUL-terminated and
        // outlive the call.
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let error = std::io::Error::last_os_error();
            return Err(ToolError::Failed(match error.raw_os_error() {
                Some(ERROR_CANCELLED) => "Windows wasn't allowed to elevate them".to_owned(),
                _ => format!("Windows couldn't start them elevated: {error}"),
            }));
        }
        if info.process.is_null() {
            return Err(ToolError::Failed(
                "Windows started them elevated without a process to wait for".to_owned(),
            ));
        }
        let mut code = 0u32;
        // SAFETY: process is the handle ShellExecuteExW opened; it is closed once, here.
        let waited = unsafe {
            let waited = WaitForSingleObject(info.process, INFINITE) != WAIT_FAILED
                && GetExitCodeProcess(info.process, &mut code) != 0;
            CloseHandle(info.process);
            waited
        };
        match waited {
            true => Ok(code),
            false => Err(ToolError::Failed(format!(
                "couldn't wait for the elevated steps: {}",
                std::io::Error::last_os_error()
            ))),
        }
    }

    pub(super) fn background() -> bool {
        // SAFETY: plain numbers and this thread's pseudo handle.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) != 0 }
    }

    /// The drive letters in use, a bit each from A.
    pub(super) fn used_letters() -> u32 {
        // SAFETY: it takes nothing and returns a number.
        unsafe { GetLogicalDrives() }
    }
}
