//! The processes of a subscription, which end together: `gh webhook forward` runs gh's webhook
//! extension (`gh-webhook`) as a process of its own, which holds gh's output and the
//! repository's one forward. Killing gh alone would leave it running, so a renewed forward
//! would fail with `Hook already exists` and the old one would go on printing events. A program
//! asked for its version ([`crate::llm::policy::tools`]) ends with what it started too.

use std::io;
use std::process::ExitStatus;

use tokio::process::{Child, Command};

/// A started command and the processes it starts, all killed when it is dropped: on Windows
/// those of a job object that kills them once closed, which holds the command from before it
/// runs; on Unix its process group. Elsewhere, only the command itself.
pub(crate) struct Tree {
    child: Child,
    /// Closing it kills every process in it.
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
}

impl Tree {
    /// Starts `cmd` with what it starts in its tree. On Windows it starts suspended and runs
    /// once its job holds it; one that can't have a job runs without one, and is then killed
    /// alone.
    pub(crate) fn spawn(cmd: &mut Command) -> io::Result<Self> {
        cmd.kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_SUSPENDED: u32 = 0x0000_0004;
            cmd.creation_flags(CREATE_SUSPENDED);
            let child = cmd.spawn()?;
            let job = windows::job_of(&child);
            // An error drops `child`, which kills it before it ran.
            crate::evidence::resume(&child)?;
            Ok(Self { child, _job: job })
        }
        #[cfg(not(windows))]
        {
            #[cfg(unix)]
            cmd.process_group(0);
            Ok(Self {
                child: cmd.spawn()?,
            })
        }
    }

    pub(crate) fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Waits until the command ends, then ends what it started that still runs: on Windows once
    /// this is dropped, on Unix before the command is reaped, as its group can't be ended after.
    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            while !has_ended(pid)? {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            self.kill_group();
        }
        self.child.wait().await
    }

    #[cfg(unix)]
    fn kill_group(&self) {
        if let Some(pid) = self.child.id() {
            // SAFETY: A plain signal to the process group the unreaped child leads, so its
            // ID isn't reused. One already gone is no error worth telling.
            unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

/// Whether the child `pid` has ended, which leaves it to be reaped.
#[cfg(unix)]
fn has_ended(pid: u32) -> io::Result<bool> {
    // SAFETY: All zeros is a valid `siginfo_t`, and stays so while the child runs.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: `info` is valid for the call, which only reads the state of a child of ours.
    let asked = unsafe { libc::waitid(libc::P_PID, pid, &mut info, options) };
    if asked == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.si_signo == libc::SIGCHLD)
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr;

    use tokio::process::Child;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    }

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;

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

    /// A job that holds `child`, which hasn't run yet, so it holds every process it starts,
    /// and kills them all once closed.
    pub(super) fn job_of(child: &Child) -> Option<OwnedHandle> {
        let process = child.raw_handle()?;
        // SAFETY: Both arguments may be null; the result is checked before use.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return None;
        }
        // SAFETY: A new, valid handle that nothing else owns.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = ExtendedLimits::default();
        limits.basic.limit_flags = KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` is a JOBOBJECT_EXTENDED_LIMIT_INFORMATION of the size passed.
        let limited = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                EXTENDED_LIMIT_INFORMATION,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of::<ExtendedLimits>() as u32,
            )
        };
        // SAFETY: Both handles are valid for the call.
        let assigned =
            limited != 0 && unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } != 0;
        assigned.then_some(job)
    }
}
