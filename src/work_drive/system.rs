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
use super::mount_task::{Trial, definition};
use super::{AccountPath, Drive, Elevated, Machine, OsCommand, file_folder};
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

    fn account_path(&self) -> Result<Option<AccountPath>, String> {
        account_path()
    }

    fn set_account_path(&self, path: &AccountPath) -> Result<(), String> {
        set_account_path(path)
    }

    fn make_work_folder(&self, folder: &Path) -> Result<(), String> {
        make_work_folder(folder)
    }

    fn pace(&self) -> &dyn Pace {
        &self.pace
    }
}

#[cfg(windows)]
fn account_path() -> Result<Option<AccountPath>, String> {
    windows::account_path()
}

#[cfg(windows)]
fn set_account_path(path: &AccountPath) -> Result<(), String> {
    windows::set_account_path(path)
}

#[cfg(not(windows))]
fn account_path() -> Result<Option<AccountPath>, String> {
    Err("only Windows keeps an account's PATH in its registry".to_owned())
}

#[cfg(not(windows))]
fn set_account_path(_path: &AccountPath) -> Result<(), String> {
    Err("only Windows keeps an account's PATH in its registry".to_owned())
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

/// [`run`], with why it failed as text.
pub(crate) fn run_said(command: &OsCommand) -> Result<String, String> {
    run(command).map_err(|error| match error {
        ToolError::Missing => format!("{} isn't on this machine", command.program),
        ToolError::Failed(said) => said,
    })
}

/// Where `program` is: on Windows the system's own (System32, as Windows itself says, not the
/// environment, which the account may change), so no other program of its name runs in its
/// place, elevated least of all; on macOS /usr/bin's. A program named by its absolute path is
/// that one.
fn program_path(program: &str) -> PathBuf {
    if Path::new(program).is_absolute() {
        return PathBuf::from(program);
    }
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

/// Runs the command `on` makes of a new file's path, with `bytes` in the file, in `folder`,
/// which only SYSTEM and administrators may change: what it said, or why it failed. The file
/// goes once the command is done.
fn run_on_file(
    folder: &Path,
    extension: &str,
    bytes: &[u8],
    on: impl Fn(&str) -> OsCommand,
) -> Result<String, String> {
    let file = folder.join(format!("setup-{}.{extension}", uuid::Uuid::new_v4()));
    let said = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .and_then(|mut written| written.write_all(bytes))
        .map_err(|error| format!("writing {}: {error}", file.display()))
        .and_then(|()| run_said(&on(&file.to_string_lossy())));
    let _ = std::fs::remove_file(&file);
    said
}

/// Runs diskpart on `script` from a file in `folder` (see [`super::Elevated::Diskpart`]).
pub(crate) fn diskpart(folder: &Path, script: &str) -> Result<String, String> {
    run_on_file(folder, "txt", script.as_bytes(), |file| {
        OsCommand::new("diskpart", &["/s", file])
    })
}

/// Makes `drive`'s scheduled task, or makes it again, from its definition (see
/// [`super::Elevated::MakeTask`]), in UTF-16 as schtasks reads it, with the PowerShell in
/// `windows`, the Windows folder.
pub(crate) fn make_task(windows: &Path, drive: &Drive) -> Result<String, String> {
    let folder = file_folder(drive).map_err(|error| error.to_string())?;
    let xml: Vec<u8> = format!("\u{FEFF}{}", definition(drive, &powershell_path(windows)))
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    run_on_file(&folder, "xml", &xml, |file| {
        let args = ["/Create", "/TN", &drive.task, "/XML", file, "/F"];
        OsCommand::new("schtasks", &args)
    })
}

/// Windows' own PowerShell, in `windows`, the Windows folder.
pub(super) fn powershell_path(windows: &Path) -> PathBuf {
    let parts = ["System32", "WindowsPowerShell", "v1.0", "powershell.exe"];
    super::under(super::Os::Windows, windows, &parts)
}

/// The machine, elevated, as the setup tries its start-up task, with the Windows folder.
pub(crate) struct SystemTrial<'a>(pub(crate) &'a Path);

impl Trial for SystemTrial<'_> {
    fn run(&self, command: &OsCommand) -> Result<String, String> {
        let mut command = command.clone();
        if command.program == "powershell" {
            command.program = powershell_path(self.0).to_string_lossy().into_owned();
        }
        run_said(&command)
    }

    fn hold(&self, letter: char) -> Option<Box<dyn std::any::Any>> {
        // What looks at a new volume for a moment, such as an indexer, lets go of it.
        for _ in 0..10 {
            if let Some(volume) = lock_volume(letter) {
                return Some(Box::new(volume));
            }
            self.wait(Duration::from_millis(500));
        }
        None
    }

    fn log(&self, path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap_or_default()
    }

    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(windows)]
fn lock_volume(letter: char) -> Option<std::fs::File> {
    windows::lock_volume(letter)
}

#[cfg(not(windows))]
fn lock_volume(_letter: char) -> Option<std::fs::File> {
    None
}

/// Checks, before format formats drive `letter`, that it is a partition of the disk image
/// `vhdx`, attached, as the PowerShell in `windows`, the Windows folder, says, and has no file
/// system yet (see [`super::Elevated::CheckDrive`]): what PowerShell said, or why not.
pub(crate) fn check_drive(windows: &Path, vhdx: &Path, letter: char) -> Result<String, String> {
    let check = super::Elevated::CheckDrive {
        vhdx: vhdx.to_path_buf(),
        letter,
    };
    let said = SystemTrial(windows).run(&check.command().ok_or("the check runs no program")?)?;
    let root = PathBuf::from(format!("{letter}:\\"));
    match SystemFacts
        .volume(&root)
        .and_then(|volume| volume.file_system)
    {
        Some(file_system) => Err(format!(
            "{letter}: has a file system already ({file_system}), so it isn't the new Dev Drive"
        )),
        None => Ok(said),
    }
}

/// Makes `folder`, and those above it that aren't there, as an administrator, so that only
/// SYSTEM and administrators may use it (see [`super::Elevated::MakeFolder`]).
#[cfg(windows)]
pub(crate) fn make_private_folder(folder: &Path) -> Result<(), String> {
    windows::make_private_folder(folder)
}

#[cfg(not(windows))]
pub(crate) fn make_private_folder(_folder: &Path) -> Result<(), String> {
    Err("only Windows runs the setup's steps elevated".to_owned())
}

/// Makes the work folder `folder`, and those above it that aren't there: on Windows so that
/// only this account, SYSTEM and administrators may use it, as its folders were in the
/// account's own; one there already must be one of theirs, and no link.
#[cfg(windows)]
fn make_work_folder(folder: &Path) -> Result<(), String> {
    windows::make_work_folder(folder)
}

#[cfg(not(windows))]
fn make_work_folder(folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|error| format!("making {}: {error}", folder.display()))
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
    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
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

    /// The volume of drive `letter`, locked and dismounted, until the file is dropped: none
    /// when anything has a file or folder on it open, as Windows says, so what it holds may be
    /// detached without taking it from under a program.
    pub(super) fn lock_volume(letter: char) -> Option<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        let volume = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(format!(r"\\.\{letter}:"))
            .ok()?;
        let control = |code: u32| {
            let mut returned = 0u32;
            // SAFETY: the handle is open; these codes take and give no data.
            unsafe {
                DeviceIoControl(
                    volume.as_raw_handle(),
                    code,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                ) != 0
            }
        };
        (control(FSCTL_LOCK_VOLUME) && control(FSCTL_DISMOUNT_VOLUME)).then_some(volume)
    }

    /// The drive letters in use, a bit each from A.
    pub(super) fn used_letters() -> u32 {
        // SAFETY: it takes nothing and returns a number.
        unsafe { GetLogicalDrives() }
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn RegSetKeyValueW(
            key: isize,
            sub_key: *const u16,
            value: *const u16,
            kind: u32,
            data: *const c_void,
            size: u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageTimeoutW(
            window: isize,
            message: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    /// HKEY_CURRENT_USER: `(HKEY)(ULONG_PTR)(LONG)0x80000001`, sign-extended.
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
    const RRF_RT_ANY: u32 = 0x0000_FFFF;
    const RRF_NOEXPAND: u32 = 0x1000_0000;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_MORE_DATA: i32 = 234;
    const ERROR_UNSUPPORTED_TYPE: i32 = 1630;
    const HWND_BROADCAST: isize = 0xFFFF;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    /// The account's own PATH, `HKCU\Environment`'s `Path`, as UTF-16 from the registry, with
    /// its variables unexpanded: none when there is none.
    pub(super) fn account_path() -> Result<Option<super::AccountPath>, String> {
        let (environment, name) = (wide(OsStr::new("Environment")), wide(OsStr::new("Path")));
        let text = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut units: Vec<u16> = vec![0; 4096];
        for _ in 0..5 {
            let (mut kind, mut size) = (0u32, u32::try_from(units.len() * 2).unwrap_or(u32::MAX));
            // SAFETY: the names are NUL-terminated, and units is writable for `size` bytes.
            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    environment.as_ptr(),
                    name.as_ptr(),
                    text,
                    &mut kind,
                    units.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            match status {
                0 => {
                    let mut value = &units[..(size as usize / 2).min(units.len())];
                    while let [rest @ .., 0] = value {
                        value = rest;
                    }
                    let value = String::from_utf16(value)
                        .map_err(|_| "it holds text that isn't Unicode".to_owned())?;
                    let expand = kind == REG_EXPAND_SZ;
                    return Ok(Some(super::AccountPath { expand, value }));
                }
                ERROR_FILE_NOT_FOUND => return Ok(None),
                // It grew: `size` says how large it is now.
                ERROR_MORE_DATA => units = vec![0; (size as usize).div_ceil(2) + 1],
                ERROR_UNSUPPORTED_TYPE => {
                    let mut kind = 0u32;
                    // SAFETY: the names are NUL-terminated; it only reads the value's type.
                    unsafe {
                        RegGetValueW(
                            HKEY_CURRENT_USER,
                            environment.as_ptr(),
                            name.as_ptr(),
                            RRF_RT_ANY | RRF_NOEXPAND,
                            &mut kind,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    };
                    return Err(format!("it is a {}, not text", type_name(kind)));
                }
                error => return Err(std::io::Error::from_raw_os_error(error).to_string()),
            }
        }
        Err("it kept changing as it was read".to_owned())
    }

    /// A registry value's type, as `reg` names it.
    fn type_name(kind: u32) -> String {
        let named = [
            "REG_NONE",
            "REG_SZ",
            "REG_EXPAND_SZ",
            "REG_BINARY",
            "REG_DWORD",
            "REG_DWORD_BIG_ENDIAN",
            "REG_LINK",
            "REG_MULTI_SZ",
            "REG_RESOURCE_LIST",
            "REG_FULL_RESOURCE_DESCRIPTOR",
            "REG_RESOURCE_REQUIREMENTS_LIST",
            "REG_QWORD",
        ];
        named.get(kind as usize).map_or_else(
            || format!("value of type {kind}"),
            |name| (*name).to_owned(),
        )
    }

    /// Writes the account's own PATH as UTF-16 through the registry, of its type, then tells
    /// the windows running the environment changed, as setx does, waiting at most 5 seconds
    /// for each and none for one that hangs.
    pub(super) fn set_account_path(path: &super::AccountPath) -> Result<(), String> {
        let (environment, name) = (wide(OsStr::new("Environment")), wide(OsStr::new("Path")));
        let data: Vec<u16> = path.value.encode_utf16().chain(Some(0)).collect();
        let size = u32::try_from(data.len() * 2).map_err(|_| "it is too long".to_owned())?;
        let kind = match path.expand {
            true => REG_EXPAND_SZ,
            false => REG_SZ,
        };
        // SAFETY: the names are NUL-terminated, and data is `size` bytes of NUL-terminated text.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                environment.as_ptr(),
                name.as_ptr(),
                kind,
                data.as_ptr().cast(),
                size,
            )
        };
        if status != 0 {
            return Err(std::io::Error::from_raw_os_error(status).to_string());
        }
        let mut result = 0usize;
        // SAFETY: lparam is a NUL-terminated string that outlives the call, which it only reads.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                environment.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            )
        };
        Ok(())
    }

    /// SECURITY_ATTRIBUTES.
    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        #[cfg(test)]
        fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor: *mut c_void,
            revision: u32,
            information: u32,
            text: *mut *mut u16,
            length: *mut u32,
        ) -> i32;
        #[cfg(test)]
        fn GetFileSecurityW(
            name: *const u16,
            information: u32,
            descriptor: *mut c_void,
            length: u32,
            needed: *mut u32,
        ) -> i32;
        #[cfg(test)]
        fn SetFileSecurityW(name: *const u16, information: u32, descriptor: *mut c_void) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, text: *mut *mut u16) -> i32;
        fn GetSecurityDescriptorDacl(
            descriptor: *mut c_void,
            present: *mut i32,
            dacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn GetSecurityInfo(
            handle: *mut c_void,
            kind: u32,
            information: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn SetSecurityInfo(
            handle: *mut c_void,
            kind: u32,
            information: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
        fn IsWellKnownSid(sid: *mut c_void, kind: u32) -> i32;
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: u32,
            information: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateDirectoryW(path: *const u16, attributes: *const SecurityAttributes) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
        fn GetCurrentProcess() -> *mut c_void;
    }

    const SDDL_REVISION_1: u32 = 1;
    const SE_FILE_OBJECT: u32 = 1;
    const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
    const WIN_LOCAL_SYSTEM_SID: u32 = 22;
    const WIN_BUILTIN_ADMINISTRATORS_SID: u32 = 26;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER: u32 = 1;
    const READ_CONTROL: u32 = 0x0002_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const ERROR_ALREADY_EXISTS: i32 = 183;
    /// A DACL, protected from what the folders above it allow, that lets SYSTEM and
    /// administrators use a folder and what is in it.
    const ADMINISTRATORS_ONLY: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

    /// Memory Windows allocated with LocalAlloc, freed when this is dropped.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Windows allocated it with LocalAlloc; it is freed once, here.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    fn last_error() -> String {
        std::io::Error::last_os_error().to_string()
    }

    /// The NUL-terminated UTF-16 text at `text`.
    ///
    /// # Safety
    /// `text` points at NUL-terminated UTF-16.
    unsafe fn text_at(text: *const u16) -> String {
        let mut length = 0;
        // SAFETY: the text goes on to its NUL.
        while unsafe { *text.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the `length` units before the NUL are the text's.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) })
    }

    /// The security descriptor `sddl` describes.
    fn descriptor(sddl: &str) -> Result<Local, String> {
        let text = wide(OsStr::new(sddl));
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: text is NUL-terminated; Windows allocates the descriptor, which Local frees.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        match made {
            0 => Err(last_error()),
            _ => Ok(Local(descriptor)),
        }
    }

    /// `sid` as SDDL names it (S-1-5-21-…).
    ///
    /// # Safety
    /// `sid` points at a valid SID.
    unsafe fn sid_text(sid: *mut c_void) -> Result<String, String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: sid is valid; Windows allocates the text, which Local frees.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(last_error());
        }
        let _free = Local(text.cast());
        // SAFETY: Windows wrote NUL-terminated text there.
        Ok(unsafe { text_at(text) })
    }

    /// This process's account's SID, as SDDL names it.
    fn account_sid() -> Result<String, String> {
        let mut token = std::ptr::null_mut();
        // SAFETY: GetCurrentProcess is a pseudo handle; token gets a handle, closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(last_error());
        }
        // TOKEN_USER, then the SID it points at; u64s keep it aligned.
        let mut buffer: Vec<u64> = vec![0; 64];
        let mut returned = 0u32;
        // SAFETY: token is open for TOKEN_QUERY, and buffer writable for its length in bytes.
        let read = unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER,
                buffer.as_mut_ptr().cast(),
                u32::try_from(buffer.len() * size_of::<u64>()).unwrap_or(u32::MAX),
                &mut returned,
            )
        };
        let error = last_error();
        // SAFETY: token was opened above, and is closed once, here.
        unsafe { CloseHandle(token) };
        if read == 0 {
            return Err(error);
        }
        // SAFETY: TOKEN_USER starts with SID_AND_ATTRIBUTES, whose first field points at the
        // account's SID, in the buffer.
        unsafe { sid_text(buffer.as_ptr().cast::<*mut c_void>().read()) }
    }

    /// Makes the folder `path` with the DACL `sddl` describes, unless it is there already:
    /// whether it made it.
    fn make_folder(path: &Path, sddl: &str) -> Result<bool, String> {
        let descriptor = descriptor(sddl)?;
        let attributes = SecurityAttributes {
            length: size_of::<SecurityAttributes>() as u32,
            descriptor: descriptor.0,
            inherit: 0,
        };
        let name = wide(path.as_os_str());
        // SAFETY: name is NUL-terminated, and attributes points at a valid descriptor.
        if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } != 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(ERROR_ALREADY_EXISTS) => Ok(false),
            _ => Err(format!("making {}: {error}", path.display())),
        }
    }

    /// Makes `folder`, and those above it that aren't there, each with the DACL `sddl`
    /// describes: whether it made `folder` itself.
    fn make_folders(folder: &Path, sddl: &str) -> Result<bool, String> {
        let missing: Vec<&Path> = folder
            .ancestors()
            .take_while(|path| std::fs::symlink_metadata(path).is_err())
            .collect();
        let mut made = false;
        for path in missing.iter().rev() {
            made = make_folder(path, sddl)?;
        }
        Ok(made && !missing.is_empty())
    }

    /// `path`, opened with `access` and not followed if it is a link, so that no one removes or
    /// renames it while it is open.
    fn open_raw(path: &Path, access: u32) -> Result<std::fs::File, String> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|error| format!("opening {}: {error}", path.display()))
    }

    /// The folder `path`, there already, opened with `access` (and to read its attributes) as
    /// [`open_raw`] opens it; and its owner's SID, and whether that is SYSTEM or the
    /// administrators. Refused when it is a link (a junction or symbolic link) or isn't a
    /// folder.
    fn open_folder(path: &Path, access: u32) -> Result<(std::fs::File, String, bool), String> {
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::io::AsRawHandle;
        let folder = open_raw(path, access | FILE_READ_ATTRIBUTES)?;
        let meta = folder
            .metadata()
            .map_err(|error| format!("reading {}: {error}", path.display()))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "{} is a link (a junction or symbolic link), which could lead anywhere",
                path.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!("{} isn't a folder", path.display()));
        }
        let (mut owner, mut descriptor) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: the handle is open with READ_CONTROL; Windows allocates the descriptor, which
        // Local frees, and owner points into it.
        let error = unsafe {
            GetSecurityInfo(
                folder.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        let _free = Local(descriptor);
        if error != 0 {
            let error = std::io::Error::from_raw_os_error(error as i32);
            return Err(format!("reading {}'s owner: {error}", path.display()));
        }
        // SAFETY: owner points at the SID in the descriptor, which lives until _free goes.
        let (sid, administrators) = unsafe {
            let administrators = IsWellKnownSid(owner, WIN_LOCAL_SYSTEM_SID) != 0
                || IsWellKnownSid(owner, WIN_BUILTIN_ADMINISTRATORS_SID) != 0;
            (sid_text(owner)?, administrators)
        };
        Ok((folder, sid, administrators))
    }

    /// Gives the open folder `folder` the DACL `sddl` describes, protected from what the
    /// folders above it allow.
    fn protect(folder: &std::fs::File, sddl: &str) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        let descriptor = descriptor(sddl)?;
        let (mut present, mut defaulted, mut dacl) = (0, 0, std::ptr::null_mut());
        // SAFETY: descriptor is valid; dacl points into it.
        let found = unsafe {
            GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted)
        };
        if found == 0 || present == 0 {
            return Err(last_error());
        }
        // SAFETY: the handle is open with WRITE_DAC, and dacl lives while descriptor does.
        let error = unsafe {
            SetSecurityInfo(
                folder.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            )
        };
        match error {
            0 => Ok(()),
            error => Err(std::io::Error::from_raw_os_error(error as i32).to_string()),
        }
    }

    /// Makes `folder`, the Dev Drive's file's, and those above it that aren't there, elevated,
    /// so that only SYSTEM and administrators may use each: no other account can change the file
    /// SYSTEM mounts at start-up. One there already must be theirs and no link, and gets that
    /// DACL too.
    pub(super) fn make_private_folder(folder: &Path) -> Result<(), String> {
        if make_folders(folder, ADMINISTRATORS_ONLY)? {
            return Ok(());
        }
        let (open, owner, administrators) = open_folder(folder, READ_CONTROL | WRITE_DAC)?;
        if !administrators {
            return Err(format!(
                "{} is there already, owned by {owner}, not by SYSTEM or the administrators: \
                 another account may have made it, and could change the Dev Drive's file in \
                 it. Pick a folder that isn't there yet, such as the default, and the setup \
                 makes it",
                folder.display()
            ));
        }
        protect(&open, ADMINISTRATORS_ONLY)
    }

    /// Makes the work folder `folder`, and those above it that aren't there, so that only this
    /// account, SYSTEM and administrators may use each, as the account's own folders are: no
    /// other account can change what runs from it. One there already must be one of theirs
    /// and no link, and keeps its DACL.
    pub(super) fn make_work_folder(folder: &Path) -> Result<(), String> {
        let account = account_sid()?;
        let sddl = format!("{ADMINISTRATORS_ONLY}(A;OICI;FA;;;{account})");
        if make_folders(folder, &sddl)? {
            return Ok(());
        }
        let (_open, owner, administrators) = open_folder(folder, READ_CONTROL)?;
        if !administrators && owner != account {
            return Err(format!(
                "{} is there already, owned by {owner}, not by your account, SYSTEM or the \
                 administrators: another account may have made it, and could change what runs \
                 from it. Remove it, or pick another work folder",
                folder.display()
            ));
        }
        Ok(())
    }

    /// The DACL of the folder `path`, as SDDL describes it: read with only the right its owner
    /// always has (`READ_CONTROL`), which GetFileSecurityW asks for, where CreateFileW asks for
    /// more.
    #[cfg(test)]
    fn dacl_of(path: &Path) -> Result<String, String> {
        let name = wide(path.as_os_str());
        // A self-relative descriptor; u64s keep it aligned.
        let mut buffer: Vec<u64> = vec![0; 128];
        loop {
            let size = u32::try_from(buffer.len() * size_of::<u64>()).unwrap_or(u32::MAX);
            let mut needed = 0u32;
            // SAFETY: name is NUL-terminated, and buffer is writable for `size` bytes.
            let read = unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    buffer.as_mut_ptr().cast(),
                    size,
                    &mut needed,
                )
            };
            if read != 0 {
                // SAFETY: Windows wrote a valid descriptor in the buffer.
                return unsafe { dacl_text(buffer.as_mut_ptr().cast()) };
            }
            if needed <= size {
                return Err(format!(
                    "reading {}'s DACL: {}",
                    path.display(),
                    last_error()
                ));
            }
            buffer = vec![0; (needed as usize).div_ceil(size_of::<u64>())];
        }
    }

    /// Gives the folder `path` the DACL `sddl` describes, with only the right its owner always
    /// has (`WRITE_DAC`), which SetFileSecurityW asks for.
    #[cfg(test)]
    fn set_dacl(path: &Path, sddl: &str) -> Result<(), String> {
        let descriptor = descriptor(sddl)?;
        let name = wide(path.as_os_str());
        // SAFETY: name is NUL-terminated, and the descriptor is valid.
        let set =
            unsafe { SetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, descriptor.0) };
        match set {
            0 => Err(format!(
                "setting {}'s DACL: {}",
                path.display(),
                last_error()
            )),
            _ => Ok(()),
        }
    }

    /// The DACL `sddl` describes, as Windows writes it back: with the names it gives the
    /// accounts it knows (`LA` for the machine's own administrator account, say).
    #[cfg(test)]
    fn normalized(sddl: &str) -> Result<String, String> {
        let descriptor = descriptor(sddl)?;
        // SAFETY: Windows made the descriptor from the SDDL.
        unsafe { dacl_text(descriptor.0) }
    }

    /// `descriptor`'s DACL, as SDDL describes it.
    ///
    /// # Safety
    /// `descriptor` points at a valid security descriptor.
    #[cfg(test)]
    unsafe fn dacl_text(descriptor: *mut c_void) -> Result<String, String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: descriptor is valid; Windows allocates the text, which Local frees.
        let made = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(last_error());
        }
        let _text = Local(text.cast());
        // SAFETY: Windows wrote NUL-terminated text there.
        Ok(unsafe { text_at(text) })
    }

    #[cfg(test)]
    mod tests {
        use std::collections::BTreeSet;
        use std::fs;

        use super::*;

        /// A DACL as SDDL describes it: its flags, and its ACEs in any order.
        fn parts(sddl: &str) -> (String, BTreeSet<String>) {
            let body = sddl.strip_prefix("D:").unwrap_or(sddl);
            let (flags, aces) = body.split_at(body.find('(').unwrap_or(body.len()));
            let aces = aces
                .split(['(', ')'])
                .filter(|ace| !ace.is_empty())
                .map(str::to_owned)
                .collect();
            (flags.to_owned(), aces)
        }

        /// Checks that only what `sddl` allows may use the folder `path`, whatever the folders
        /// above it allow.
        fn only(path: &Path, sddl: &str) {
            let (flags, aces) = parts(&dacl_of(path).unwrap());
            assert!(flags.contains('P'), "{}: {flags}", path.display());
            assert_eq!(
                aces,
                parts(&normalized(sddl).unwrap()).1,
                "{}",
                path.display()
            );
        }

        /// Gives the folder back to the account as it goes, so it can be removed: its owner,
        /// the account unless it runs elevated, may always change its DACL.
        struct GiveBack<'a>(&'a Path, String);
        impl Drop for GiveBack<'_> {
            fn drop(&mut self) {
                let _ = set_dacl(self.0, &format!("D:P(A;OICI;FA;;;{})", self.1));
            }
        }

        /// #5056: the log the mount task's own script makes, with Windows' icacls, in a folder
        /// only SYSTEM and administrators may use, lets every user read it and no more: doctor,
        /// unelevated, reads it by its path, and can't write it or list its folder.
        #[test]
        fn an_unelevated_doctor_reads_the_mount_log_and_cant_write_it() {
            let root = tempfile::tempdir().unwrap();
            let account = account_sid().unwrap();
            let folder = root.path().join("private");
            fs::create_dir(&folder).unwrap();
            // The account stands in for SYSTEM while the script runs.
            let writer = format!("{ADMINISTRATORS_ONLY}(A;OICI;FA;;;{account})");
            set_dacl(&folder, &writer).unwrap();
            let drive = crate::work_drive::tests::made_drive(&folder.join("w.vhdx"));
            let script = crate::work_drive::mount_task::script_lines(&drive).join(" ");
            let stand_ins = "function Get-DiskImage { throw 'locked' }; function Start-Sleep { };";
            let ran = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg(format!("{stand_ins} {script}"))
                .output()
                .unwrap();
            assert_eq!(ran.status.code(), Some(1), "{ran:?}");

            let log = folder.join("mount.log");
            let (_, aces) = parts(&dacl_of(&log).unwrap());
            let users: Vec<&String> = aces.iter().filter(|ace| ace.ends_with(";BU")).collect();
            assert_eq!(users, ["A;;FR;;;BU"], "{aces:?}");

            // As SYSTEM leaves them: nothing is the account's own.
            let _log_back = GiveBack(&log, account.clone());
            let _folder_back = GiveBack(&folder, account);
            set_dacl(&log, "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)").unwrap();
            set_dacl(&folder, ADMINISTRATORS_ONLY).unwrap();
            let read = fs::read_to_string(&log).unwrap();
            assert!(read.contains("try 20 of 20: locked"), "{read}");
            // An elevated run, as CI's may be, is an administrator's.
            if fs::read_dir(&folder).is_err() {
                let written = fs::OpenOptions::new().append(true).open(&log);
                assert_eq!(
                    written.unwrap_err().kind(),
                    std::io::ErrorKind::PermissionDenied
                );
            }
        }

        /// #2268: the setup makes the work folder on the Dev Drive, and those above it that
        /// aren't there, so that only the account, SYSTEM and the administrators may use them,
        /// whatever the drive's root lets every account do, as the account's own folders are.
        /// One there already, the account's, is used as it is; a link (a junction) is refused,
        /// as it could lead anywhere. The folder of the Dev Drive's file is made for SYSTEM and
        /// the administrators alone; one there already must be theirs, and no link.
        #[test]
        fn the_setup_makes_its_folders_for_their_owners_alone() {
            let root = tempfile::tempdir().unwrap();
            let account = account_sid().unwrap();
            let theirs = format!("{ADMINISTRATORS_ONLY}(A;OICI;FA;;;{account})");
            let work = root.path().join("drive").join("proofkin");
            make_work_folder(&work).unwrap();
            only(&work, &theirs);
            only(work.parent().unwrap(), &theirs);
            fs::write(work.join("kept"), "kept").unwrap();
            make_work_folder(&work).unwrap();
            assert_eq!(fs::read_to_string(work.join("kept")).unwrap(), "kept");
            only(&work, &theirs);

            let link = root.path().join("link");
            crate::work_drive::copy::junction(&work, &link).unwrap();
            for made in [make_work_folder(&link), make_private_folder(&link)] {
                let error = made.unwrap_err();
                let named = "is a link (a junction or symbolic link), which could lead anywhere";
                assert!(error.ends_with(named), "{error}");
            }
            fs::remove_dir(&link).unwrap();
            assert!(work.join("kept").is_file());

            let there = root.path().join("there");
            fs::create_dir(&there).unwrap();
            let (_, owner, administrators) = open_folder(&there, READ_CONTROL).unwrap();
            let before = dacl_of(&there).unwrap();
            let made = make_private_folder(&there);
            if administrators {
                // Elevated, what this process makes is the administrators'.
                made.unwrap();
                only(&there, ADMINISTRATORS_ONLY);
            } else {
                let error = made.unwrap_err();
                let named = format!("owned by {owner}, not by SYSTEM or the administrators");
                assert!(error.contains(&named), "{error}");
                assert_eq!(dacl_of(&there).unwrap(), before);
            }

            let vhdx = root.path().join("vhdx");
            let _back = GiveBack(&vhdx, account);
            make_private_folder(&vhdx).unwrap();
            only(&vhdx, ADMINISTRATORS_ONLY);
        }
    }
}
