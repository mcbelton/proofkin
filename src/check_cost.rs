//! What a check's processes use, where the platform can measure it (issue #1112): on
//! Windows a job object holds them, keeps their peak memory and processor time and ends them
//! all when the check is cancelled or times out (#2348); on Linux the check's process group is
//! read from `/proc` every half second. Elsewhere nothing is measured and the check's evidence
//! leaves its cost out.

use tokio::process::Child;

use crate::evidence::CheckCost;

#[cfg(windows)]
pub(crate) use windows::Meter;

#[cfg(target_os = "linux")]
pub(crate) use linux::Meter;

/// Measures nothing: this platform can't say what a check used.
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) struct Meter;

#[cfg(not(any(windows, target_os = "linux")))]
impl Meter {
    pub(crate) fn start(_child: &Child) -> Option<Self> {
        None
    }

    pub(crate) fn finish(self) -> Option<CheckCost> {
        None
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr;

    use super::{CheckCost, Child};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
        fn QueryInformationJobObject(
            job: RawHandle,
            class: i32,
            info: *mut c_void,
            size: u32,
            returned: *mut u32,
        ) -> i32;
    }

    const BASIC_ACCOUNTING_INFORMATION: i32 = 1;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct Accounting {
        /// In 100-nanosecond units.
        total_user_time: i64,
        total_kernel_time: i64,
        period_user_time: i64,
        period_kernel_time: i64,
        page_faults: u32,
        total_processes: u32,
        active_processes: u32,
        terminated_processes: u32,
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

    /// A job object holding the check's processes, and those they start. It sets no
    /// limits: closing it leaves them running, and [`Meter::end`] ends them.
    pub(crate) struct Meter(OwnedHandle);

    impl Meter {
        /// The job of `child`, which holds what it starts from then on: a check starts
        /// suspended until its job holds it (`evidence::Running::start`), so it holds all.
        pub(crate) fn start(child: &Child) -> Option<Self> {
            let process = child.raw_handle()?;
            // SAFETY: Both arguments may be null; the result is checked before use.
            let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if job.is_null() {
                return None;
            }
            // SAFETY: A new, valid handle that nothing else owns.
            let job = unsafe { OwnedHandle::from_raw_handle(job) };
            // SAFETY: Both handles are valid for the call.
            let assigned = unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) };
            (assigned != 0).then_some(Self(job))
        }

        /// Ends every process in the job at once, without waiting for them: the check's and all
        /// they started, even one whose parent already exited or that was started after a walk
        /// of the check's process tree (`taskkill /T`) looked, which would run on and keep the
        /// check's output pipes open. The job still says what they used. Whether it could.
        pub(crate) fn end(&self) -> bool {
            // SAFETY: The job handle is valid for the call.
            unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
        }

        pub(crate) fn finish(self) -> Option<CheckCost> {
            let mut accounting = Accounting::default();
            let mut limits = ExtendedLimits::default();
            let cpu_millis = query(&self.0, BASIC_ACCOUNTING_INFORMATION, &mut accounting)
                .then(|| {
                    let units = accounting.total_user_time + accounting.total_kernel_time;
                    u64::try_from(units).ok().map(|units| units / 10_000)
                })
                .flatten();
            let peak_memory = query(&self.0, EXTENDED_LIMIT_INFORMATION, &mut limits)
                .then_some(limits.peak_job_memory as u64)
                .filter(|bytes| *bytes > 0);
            (cpu_millis.is_some() || peak_memory.is_some()).then_some(CheckCost {
                peak_memory,
                cpu_millis,
            })
        }
    }

    fn query<T>(job: &OwnedHandle, class: i32, info: &mut T) -> bool {
        // SAFETY: `info` is a writable struct of the size passed, laid out as `class` asks.
        unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                class,
                ptr::from_mut(info).cast(),
                std::mem::size_of::<T>() as u32,
                ptr::null_mut(),
            ) != 0
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use super::{CheckCost, Child, of_group};

    const EVERY: Duration = Duration::from_millis(500);

    /// Reads the check's process group (see `evidence::shell`) until the check ends.
    pub(crate) struct Meter {
        stop: mpsc::Sender<()>,
        reading: JoinHandle<Reading>,
        page: u64,
        ticks: u64,
    }

    /// The most the group used at once: resident pages, and clock ticks of processor time
    /// (its processes' own and that of the children they waited for).
    #[derive(Default, Clone, Copy)]
    struct Reading {
        pages: u64,
        ticks: u64,
        seen: bool,
    }

    impl Meter {
        pub(crate) fn start(child: &Child) -> Option<Self> {
            let group = child.id()?;
            // SAFETY: sysconf only reads system configuration.
            let (page, ticks) = unsafe {
                (
                    libc::sysconf(libc::_SC_PAGESIZE),
                    libc::sysconf(libc::_SC_CLK_TCK),
                )
            };
            let (page, ticks) = (u64::try_from(page).ok()?, u64::try_from(ticks).ok()?);
            if page == 0 || ticks == 0 {
                return None;
            }
            let first = read(group);
            let (stop, stopped) = mpsc::channel::<()>();
            let reading = std::thread::Builder::new()
                .name("proofkin check cost".into())
                .spawn(move || {
                    let mut most = first;
                    while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(EVERY) {
                        let now = read(group);
                        most.pages = most.pages.max(now.pages);
                        most.ticks = most.ticks.max(now.ticks);
                        most.seen |= now.seen;
                    }
                    most
                })
                .ok()?;
            Some(Self {
                stop,
                reading,
                page,
                ticks,
            })
        }

        pub(crate) fn finish(self) -> Option<CheckCost> {
            let _ = self.stop.send(());
            let most = self.reading.join().ok()?;
            most.seen.then(|| CheckCost {
                peak_memory: Some(most.pages * self.page).filter(|bytes| *bytes > 0),
                cpu_millis: Some(most.ticks * 1000 / self.ticks),
            })
        }
    }

    /// What the processes of `group` use now.
    fn read(group: u32) -> Reading {
        let mut reading = Reading::default();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return reading;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            if let Some((pages, ticks)) = of_group(&stat, group) {
                reading.pages += pages;
                reading.ticks += ticks;
                reading.seen = true;
            }
        }
        reading
    }
}

/// A process's resident pages and clock ticks of processor time (its own and that of the
/// children it waited for), from its `/proc/<pid>/stat` on Linux, if it is in `group`.
#[cfg(any(target_os = "linux", test))]
fn of_group(stat: &str, group: u32) -> Option<(u64, u64)> {
    // The command name may hold spaces and parentheses: fields start after the last ')'.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    // Field 3 (the state) is the first here.
    let field = |n: usize| fields.get(n - 3)?.parse::<u64>().ok();
    if field(5)? != u64::from(group) {
        return None;
    }
    let ticks = field(14)? + field(15)? + field(16)? + field(17)?;
    Some((field(24)?, ticks))
}

#[cfg(test)]
mod tests {
    /// A Linux process's stat line is read after its name, which may hold spaces and
    /// parentheses, and only the check's process group counts.
    #[test]
    fn a_process_stat_line_gives_its_pages_and_ticks_by_group() {
        let stat = "42 (a (b) c) S 1 42 42 0 -1 0 0 0 0 0 7 3 2 1 20 0 1 0 100 4096 9";
        assert_eq!(super::of_group(stat, 42), Some((9, 13)));
        assert_eq!(super::of_group(stat, 43), None);
    }
}
