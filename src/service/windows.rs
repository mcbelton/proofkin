use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result};
use tokio::process::{Child, Command};

#[link(name = "secur32")]
unsafe extern "system" {
    fn GetUserNameExW(format: i32, name: *mut u16, size: *mut u32) -> u8;
}

pub(super) fn current_user() -> Result<String> {
    let mut name = [0; 1024];
    let mut size = name.len() as u32;
    // NameSamCompatible: DOMAIN\user, which Task Scheduler resolves to the user's SID.
    if unsafe { GetUserNameExW(2, name.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error()).context("finding the current Windows user");
    }
    Ok(String::from_utf16(&name[..size as usize])?)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FreeConsole() -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> RawHandle;
    fn Process32FirstW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    fn QueryFullProcessImageNameW(
        process: RawHandle,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn GetCurrentProcess() -> RawHandle;
    fn GetProcessTimes(
        process: RawHandle,
        created: *mut FileTime,
        exited: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn WaitForSingleObject(handle: RawHandle, millis: u32) -> u32;
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(job: RawHandle, class: i32, info: *const c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
}

pub(super) fn configure_console() -> Result<()> {
    let Some(parent) = parent_console_host() else {
        // Manual runs and older tasks did not start through headless conhost.
        unsafe { FreeConsole() };
        return Ok(());
    };
    // Keep the console attached: otherwise conhost exits and the task goes idle.
    std::thread::Builder::new()
        .spawn(move || {
            const INFINITE: u32 = u32::MAX;
            const WAIT_OBJECT_0: u32 = 0;
            if unsafe { WaitForSingleObject(parent.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                eprintln!(
                    "waiting for the sign-in task's console host: {}",
                    io::Error::last_os_error()
                );
                std::process::exit(1);
            }
            // /End kills conhost; exiting closes the job handle and stops the agent.
            std::process::exit(0);
        })
        .map(drop)
        .context("starting the console host watcher")
}

fn parent_console_host() -> Option<OwnedHandle> {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let process = unsafe {
        OpenProcess(
            SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            parent_process_id()?,
        )
    };
    if process.is_null() {
        return None;
    }
    let parent = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut image = vec![0; 32_768];
    let mut size = image.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut size) } == 0 {
        return None;
    }
    let image = OsString::from_wide(&image[..size as usize]);
    let name = Path::new(&image).file_name()?;
    if !name.eq_ignore_ascii_case("conhost.exe") {
        return None;
    }
    // A reused parent PID would name a process created after the supervisor.
    let own_creation = process_creation_time(unsafe { GetCurrentProcess() })?;
    (process_creation_time(process)? < own_creation).then_some(parent)
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    process: u32,
    default_heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

fn parent_process_id() -> Option<u32> {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot as isize == -1 {
        return None;
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let pid = std::process::id();
    let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
    entry.size = std::mem::size_of::<ProcessEntry>() as u32;
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        if entry.process == pid {
            return Some(entry.parent);
        }
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    None
}

#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}

fn process_creation_time(process: RawHandle) -> Option<u64> {
    let mut created = FileTime::default();
    let mut exited = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| (u64::from(created.high) << 32) | u64::from(created.low))
}

#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    process_user_time: i64,
    job_user_time: i64,
    limit_flags: u32,
    min_working_set: usize,
    max_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io_counters: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

/// Ending a scheduled task can kill the supervisor abruptly. Closing its job
/// handle then kills the agent and its children, not just the task's action. A child started to
/// leave the job goes on: the gh that may be renewing a sign-in (`gh_auth::asking`).
pub(crate) struct Job(OwnedHandle);

impl Job {
    pub(crate) fn new(command: &mut Command) -> Result<Self> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        const BREAKAWAY_OK: u32 = 0x0800;
        const EXTENDED_LIMIT_INFORMATION: i32 = 9;
        command.creation_flags(CREATE_NO_WINDOW);
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error()).context("creating the agent's Windows job");
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(job) });
        let mut limits = ExtendedLimits::default();
        limits.basic.limit_flags = KILL_ON_JOB_CLOSE | BREAKAWAY_OK;
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                EXTENDED_LIMIT_INFORMATION,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of::<ExtendedLimits>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error())
                .context("setting the agent's Windows job limits");
        }
        Ok(job)
    }

    pub(crate) fn attach(&self, child: &mut Child) -> Result<()> {
        let process = child
            .raw_handle()
            .context("the agent has no process handle")?;
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
            let error = io::Error::last_os_error();
            // A child that already exited no longer needs to be attached.
            if child.try_wait()?.is_none() {
                return Err(error).context("attaching the agent to its Windows job");
            }
        }
        Ok(())
    }
}
