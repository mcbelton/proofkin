use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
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
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(job: RawHandle, class: i32, info: *const c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
}

pub(super) fn detach_console() {
    // There may be no console attached already.
    unsafe { FreeConsole() };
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
/// handle then kills the agent and its children, not just the task's action.
pub(super) struct Job(OwnedHandle);

impl Job {
    pub(super) fn new(command: &mut Command) -> Result<Self> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        const EXTENDED_LIMIT_INFORMATION: i32 = 9;
        command.creation_flags(CREATE_NO_WINDOW);
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error()).context("creating the agent's Windows job");
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(job) });
        let mut limits = ExtendedLimits::default();
        limits.basic.limit_flags = KILL_ON_JOB_CLOSE;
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

    pub(super) fn attach(&self, child: &mut Child) -> Result<()> {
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
