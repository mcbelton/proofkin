//! What the machine has left (processors, memory and disk space), for the machine report
//! and to hold tasks and checks back while the machine is short of them.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::time::Instant;

use crate::protocol::{DiskSpace, MachineResources, MachineSample, ResourceLimits};

/// Readings older than this are taken again; younger ones are used as they are.
const SAMPLE_EVERY: Duration = Duration::from_secs(30);
/// How often the agent's worktrees, and the model's session logs, are measured at most: walking
/// them takes a while.
const SIZE_EVERY: Duration = Duration::from_secs(600);
/// Processor use is averaged over this.
const MINUTE: Duration = Duration::from_secs(60);
const GIB: u64 = 1 << 30;
/// The least memory work starts with, unless a tenth of the memory is more.
pub(crate) const MEMORY_FLOOR: u64 = 2 * GIB;
/// The least free space on a volume work starts with, unless a tenth of it is more.
pub(crate) const DISK_FLOOR: u64 = 10 * GIB;
/// Checks don't start while the processors are busier than this, in percent over a minute.
pub(crate) const CPU_CEILING: u32 = 90;
/// `off` in this environment variable starts work without looking at the machine's resources.
pub const FLOORS_ENV: &str = "PROOFKIN_RESOURCE_FLOORS";

/// Reads the machine's resources. The program reads the machine it runs on; tests use a fake.
pub(crate) trait Probe: Send + Sync + 'static {
    /// The logical processors.
    fn processors(&self) -> Option<u32>;
    /// Processor time since a fixed point: (busy, all), in any one unit.
    fn cpu_times(&self) -> Option<(u64, u64)>;
    /// Total and available memory, in bytes.
    fn memory(&self) -> Option<(u64, u64)>;
    /// The volume that holds `path`.
    fn volume(&self, path: &Path) -> Option<Volume>;
    /// The bytes in the files under `path`, without following links.
    fn size(&self, path: &Path) -> u64;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Volume {
    /// Tells volumes apart. It stays in this process: reports have only the numbers.
    pub id: String,
    pub free: u64,
    pub total: u64,
}

/// What may wait for resources: a task waits for memory and disk space, and a check for
/// processor time too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    Task,
    Check,
}

/// Reads a [`Probe`] at most every 30 seconds (worktree sizes at most every 10 minutes)
/// and keeps what it read.
pub(crate) struct Gauge {
    probe: Box<dyn Probe>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    sampled: Option<Instant>,
    processors: Option<u32>,
    memory: Option<(u64, u64)>,
    /// The processor times last read, and when.
    cpu_mark: Option<(Instant, (u64, u64))>,
    /// The processor times at the last telemetry sample (see [`Gauge::sample_now`]).
    sample_mark: Option<(u64, u64)>,
    /// Processor use between readings, oldest first, each starting where the one before ended.
    cpu: VecDeque<CpuSpan>,
    volumes: HashMap<PathBuf, (Instant, Option<Volume>)>,
    sizes: HashMap<PathBuf, Size>,
}

struct CpuSpan {
    from: Instant,
    to: Instant,
    percent: f64,
}

#[derive(Default)]
struct Size {
    started: Option<Instant>,
    bytes: Option<u64>,
    measuring: bool,
}

impl Gauge {
    pub(crate) fn new(probe: impl Probe) -> Arc<Self> {
        let times = probe.cpu_times();
        Arc::new(Self {
            probe: Box::new(probe),
            state: Mutex::new(State {
                cpu_mark: times.map(|times| (Instant::now(), times)),
                sample_mark: times,
                ..State::default()
            }),
        })
    }

    /// A sample for the machine's short history (issue #1112), read now rather than kept:
    /// processor use since the last sample, memory, and free space on the volume of the
    /// Proofkin `home` and on the other volumes of the agent's `worktrees`. The tasks and
    /// checks running are the caller's to fill in.
    pub(crate) fn sample_now(&self, home: &Path, worktrees: Option<&Path>) -> MachineSample {
        let memory = self.probe.memory();
        let cpu_percent = self.probe.cpu_times().and_then(|(busy, all)| {
            let mut state = self.state.lock().unwrap();
            let (was_busy, was_all) = state.sample_mark.replace((busy, all))?;
            let spent = all.saturating_sub(was_all);
            let used = busy.saturating_sub(was_busy) as f64 * 100.0 / spent as f64;
            (spent > 0).then(|| used.clamp(0.0, 100.0).round() as u32)
        });
        let mut paths = vec![home.to_path_buf()];
        paths.extend(worktrees.map(worktree_roots).unwrap_or_default());
        let mut seen: Vec<String> = Vec::new();
        let mut disks = Vec::new();
        for path in paths {
            if let Some(volume) = self.probe.volume(&path)
                && !seen.contains(&volume.id)
            {
                disks.push(disk_space(&volume));
                seen.push(volume.id);
            }
        }
        MachineSample {
            cpu_percent,
            memory_total: memory.map(|(total, _)| total),
            memory_available: memory.map(|(_, available)| available),
            disks,
            ..MachineSample::default()
        }
    }

    /// The numbers for the machine report: the volume of the Proofkin `home`, and with the
    /// agent's `worktrees` folder, the volumes of each shared folder's worktrees that aren't
    /// the home's, and the size of the worktrees with their build caches.
    pub(crate) fn read(
        self: &Arc<Self>,
        home: &Path,
        worktrees: Option<&Path>,
    ) -> MachineResources {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        self.sample(&mut state, now);
        let home_volume = self.volume(&mut state, home, now);
        let mut seen: Vec<String> = home_volume.iter().map(|v| v.id.clone()).collect();
        let mut worktree_disks = Vec::new();
        let mut worktrees_size = None;
        if let Some(dir) = worktrees {
            for root in worktree_roots(dir) {
                if let Some(volume) = self.volume(&mut state, &root, now)
                    && !seen.contains(&volume.id)
                {
                    worktree_disks.push(disk_space(&volume));
                    seen.push(volume.id);
                }
            }
            worktrees_size = self.size(&mut state, dir, now);
        }
        MachineResources {
            processors: state.processors,
            cpu_percent: cpu_average(&state.cpu),
            memory_total: state.memory.map(|(total, _)| total),
            memory_available: state.memory.map(|(_, available)| available),
            home_disk: home_volume.as_ref().map(disk_space),
            worktree_disks,
            worktrees_size,
            session_logs_size: None,
        }
    }

    /// The last size measured of folder `dir`, measured as [`Gauge::read`] measures the
    /// worktrees: on a thread of its own, at most every 10 minutes.
    pub(crate) fn measured_size(self: &Arc<Self>, dir: &Path) -> Option<u64> {
        let mut state = self.state.lock().unwrap();
        self.size(&mut state, dir, Instant::now())
    }

    /// Why `work` can't start now, if it can't, with the default floors and ceiling (see
    /// [`Gauge::hold_with`]).
    #[cfg(test)]
    pub(crate) fn hold(&self, work: Work, volumes: &[PathBuf]) -> Option<String> {
        self.hold_with(work, volumes, &ResourceLimits::default())
    }

    /// Why `work` can't start now, if it can't: available memory under its floor, free space
    /// on one of `volumes` under its floor, or, for a check, the processors over the ceiling;
    /// `limits` sets floors and a ceiling in place of the defaults.
    pub(crate) fn hold_with(
        &self,
        work: Work,
        volumes: &[PathBuf],
        limits: &ResourceLimits,
    ) -> Option<String> {
        self.holds_with(work, volumes, limits).into_iter().next()
    }

    /// Every reason `work` can't start now, in the order [`Gauge::hold_with`] looks at them:
    /// one for the memory, one for the disks and one for the processors.
    pub(crate) fn holds_with(
        &self,
        work: Work,
        volumes: &[PathBuf],
        limits: &ResourceLimits,
    ) -> Vec<String> {
        let mut holds = Vec::new();
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        self.sample(&mut state, now);
        if let Some((total, available)) = state.memory {
            let floor = memory_floor(total, limits);
            if total > 0 && available < floor {
                holds.push(format!(
                    "waiting for memory: {} available, the floor is {}",
                    gib(available),
                    gib_up(floor)
                ));
            }
        }
        for path in volumes {
            if let Some(volume) = self.volume(&mut state, path, now) {
                let floor = disk_floor(volume.total, limits);
                if volume.total > 0 && volume.free < floor {
                    holds.push(format!(
                        "waiting for disk space: {} free, the floor is {}",
                        gib(volume.free),
                        gib_up(floor)
                    ));
                    break;
                }
            }
        }
        let ceiling = limits.cpu_ceiling.unwrap_or(CPU_CEILING);
        if work == Work::Check
            && let Some(cpu) = cpu_average(&state.cpu)
            && cpu > ceiling
        {
            holds.push(format!(
                "waiting for the processors: {cpu}% busy over the last minute, the ceiling is {ceiling}%"
            ));
        }
        holds
    }

    /// The volume holding `path` as it is now, read again even if it was read recently.
    pub(crate) fn volume_now(&self, path: &Path) -> Option<Volume> {
        self.probe.volume(path)
    }

    fn sample(&self, state: &mut State, now: Instant) {
        if state
            .sampled
            .is_some_and(|at| now.duration_since(at) < SAMPLE_EVERY)
        {
            return;
        }
        state.sampled = Some(now);
        state.processors = self.probe.processors();
        state.memory = self.probe.memory();
        let Some(times) = self.probe.cpu_times() else {
            return;
        };
        if let Some((from, (busy, all))) = state.cpu_mark {
            let spent = times.1.saturating_sub(all);
            if spent == 0 || now <= from {
                // Nothing measured since the mark: the next reading spans from it.
                return;
            }
            let used = times.0.saturating_sub(busy) as f64 * 100.0 / spent as f64;
            state.cpu.push_back(CpuSpan {
                from,
                to: now,
                percent: used.clamp(0.0, 100.0),
            });
            while state
                .cpu
                .front()
                .is_some_and(|span| now.duration_since(span.to) >= MINUTE)
            {
                state.cpu.pop_front();
            }
        }
        state.cpu_mark = Some((now, times));
    }

    fn volume(&self, state: &mut State, path: &Path, now: Instant) -> Option<Volume> {
        if let Some((at, volume)) = state.volumes.get(path)
            && now.duration_since(*at) < SAMPLE_EVERY
        {
            return volume.clone();
        }
        let volume = self.probe.volume(path);
        // Checks ask about many worktrees over time: forget the readings no longer used.
        state
            .volumes
            .retain(|_, (at, _)| now.duration_since(*at) < SAMPLE_EVERY);
        state
            .volumes
            .insert(path.to_path_buf(), (now, volume.clone()));
        volume
    }

    /// The last size measured of `dir`. A new measurement runs on a thread of its own when
    /// the last started 10 minutes ago or more.
    fn size(self: &Arc<Self>, state: &mut State, dir: &Path, now: Instant) -> Option<u64> {
        let size = state.sizes.entry(dir.to_path_buf()).or_default();
        let due = size
            .started
            .is_none_or(|at| now.duration_since(at) >= SIZE_EVERY);
        if due && !size.measuring {
            size.started = Some(now);
            size.measuring = true;
            let (gauge, dir) = (Arc::clone(self), dir.to_path_buf());
            let measuring = std::thread::Builder::new()
                .name("proofkin worktree size".into())
                .spawn(move || {
                    let bytes = gauge.probe.size(&dir);
                    let mut state = gauge.state.lock().unwrap();
                    let size = state.sizes.entry(dir).or_default();
                    size.bytes = Some(bytes);
                    size.measuring = false;
                });
            if measuring.is_err() {
                size.measuring = false;
            }
        }
        size.bytes
    }
}

/// The agent's worktrees folder, then each shared folder's worktrees in it.
pub(crate) fn worktree_roots(dir: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    roots.sort();
    roots.insert(0, dir.to_path_buf());
    roots
}

/// Processor use over the minute before the last reading, in whole percent; none until a
/// minute has been measured.
fn cpu_average(spans: &VecDeque<CpuSpan>) -> Option<u32> {
    let end = spans.back()?.to;
    let start = end.checked_sub(MINUTE)?;
    if spans.front()?.from > start {
        return None;
    }
    let busy: f64 = spans
        .iter()
        .map(|span| {
            let from = span.from.max(start);
            span.percent * span.to.saturating_duration_since(from).as_secs_f64()
        })
        .sum();
    Some((busy / MINUTE.as_secs_f64()).round() as u32)
}

fn disk_space(volume: &Volume) -> DiskSpace {
    DiskSpace {
        free: volume.free,
        total: volume.total,
    }
}

/// `bytes` in GiB to a tenth, rounded down, without a trailing `.0`: "1.4 GiB", "2 GiB".
pub(crate) fn gib(bytes: u64) -> String {
    tenths_of_gib(u128::from(bytes) * 10 / u128::from(GIB))
}

/// Like [`gib`], rounded up: for a floor, so what's shown under it is under it.
pub(crate) fn gib_up(bytes: u64) -> String {
    tenths_of_gib((u128::from(bytes) * 10).div_ceil(u128::from(GIB)))
}

fn tenths_of_gib(tenths: u128) -> String {
    match tenths % 10 {
        0 => format!("{} GiB", tenths / 10),
        tenth => format!("{}.{tenth} GiB", tenths / 10),
    }
}

/// Whether progress `text` says work waits for the machine's resources (see
/// [`Gauge::hold_with`]).
pub(crate) fn is_wait(text: &str) -> bool {
    [
        "waiting for memory: ",
        "waiting for disk space: ",
        "waiting for the processors: ",
    ]
    .iter()
    .any(|wait| text.contains(wait))
}

/// The memory floor on a machine with `total` bytes of memory: the one `limits` sets, or the
/// larger of a tenth of it and 2 GiB.
pub(crate) fn memory_floor(total: u64, limits: &ResourceLimits) -> u64 {
    limits
        .memory_floor
        .unwrap_or_else(|| (total / 10).max(MEMORY_FLOOR))
}

/// The disk floor on a volume of `total` bytes: the one `limits` sets, or the larger of a
/// tenth of it and 10 GiB.
pub(crate) fn disk_floor(total: u64, limits: &ResourceLimits) -> u64 {
    limits
        .disk_floor
        .unwrap_or_else(|| (total / 10).max(DISK_FLOOR))
}

/// A size such as `4GiB`, `500 MiB`, `20G` or `1.5tb` in bytes. Units K, M, G and T and
/// KiB, MiB, GiB and TiB count in powers of 1024, KB, MB, GB and TB in powers of 1000; a
/// number alone is bytes.
pub fn parse_size(text: &str) -> std::result::Result<u64, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let unit = unit.trim().to_ascii_lowercase();
    let scale: u64 = match unit.as_str() {
        "" | "b" => 1,
        "k" | "kib" => 1 << 10,
        "m" | "mib" => 1 << 20,
        "g" | "gib" => 1 << 30,
        "t" | "tib" => 1 << 40,
        "kb" => 1_000,
        "mb" => 1_000_000,
        "gb" => 1_000_000_000,
        "tb" => 1_000_000_000_000,
        _ => {
            return Err(format!(
                "unknown size unit '{unit}': use GiB, MiB, GB or MB"
            ));
        }
    };
    let value: f64 = number
        .parse()
        .map_err(|_| format!("'{text}' is not a size, such as 4GiB"))?;
    let bytes = value * scale as f64;
    if !bytes.is_finite() || bytes < 0.0 || bytes >= u64::MAX as f64 {
        return Err(format!("'{text}' is not a size, such as 4GiB"));
    }
    Ok(bytes.round() as u64)
}

/// Passes an agent's limits to the checks it runs in another process (the checks MCP
/// server), as JSON.
pub const LIMITS_ENV: &str = "PROOFKIN_RESOURCE_LIMITS";

static CHECK_LIMITS: Mutex<ResourceLimits> = Mutex::new(ResourceLimits {
    memory_floor: None,
    disk_floor: None,
    cpu_ceiling: None,
    machine_tasks: None,
    tasks: None,
    queue: None,
});

/// Makes this process's checks wait by `limits` (see [`check_limits`]).
pub(crate) fn set_check_limits(limits: ResourceLimits) {
    *CHECK_LIMITS.lock().unwrap() = limits;
}

/// The floors and ceiling this process's checks wait by: its agent's limits.
pub(crate) fn check_limits() -> ResourceLimits {
    *CHECK_LIMITS.lock().unwrap()
}

static SYSTEM: OnceLock<Arc<Gauge>> = OnceLock::new();
static HOLDING: AtomicBool = AtomicBool::new(false);

/// The gauge of the machine this process runs on.
pub(crate) fn system() -> Arc<Gauge> {
    SYSTEM.get_or_init(|| Gauge::new(SystemProbe)).clone()
}

/// Makes this process hold its peers' tasks and its checks back while the machine is short of
/// memory or disk space, and its checks while the processors are busy (see
/// [`Gauge::hold_with`]), unless [`FLOORS_ENV`] is `off`. The program does this when it
/// starts; the library alone starts work at once. Its checks wait by the limits in
/// [`LIMITS_ENV`], when its agent passed them.
pub fn hold_work_for_resources() {
    let off = std::env::var(FLOORS_ENV).is_ok_and(|value| value.trim().eq_ignore_ascii_case("off"));
    if !off {
        // Start measuring processor use now, so a minute of it is ready sooner.
        system();
    }
    if let Ok(limits) = std::env::var(LIMITS_ENV) {
        match serde_json::from_str(&limits) {
            Ok(limits) => set_check_limits(limits),
            Err(error) => eprintln!("ignoring {LIMITS_ENV}: {error}"),
        }
    }
    HOLDING.store(!off, Ordering::Relaxed);
}

/// The gauge that holds this process's work back, if any (see [`hold_work_for_resources`]).
pub(crate) fn admission() -> Option<Arc<Gauge>> {
    HOLDING.load(Ordering::Relaxed).then(system)
}

struct SystemProbe;

/// The machine's logical processors, as the machine report counts them.
pub(crate) fn processors() -> Option<u32> {
    SystemProbe.processors()
}

/// The machine's processor time since a fixed point, (busy, all), as the machine report reads
/// it; none where it isn't read.
pub(crate) fn cpu_times() -> Option<(u64, u64)> {
    SystemProbe.cpu_times()
}

/// The free bytes on the volume that holds `path`, or the nearest folder above it that exists.
pub(crate) fn free_space(path: &Path) -> Option<u64> {
    SystemProbe.volume(path).map(|volume| volume.free)
}

impl Probe for SystemProbe {
    fn processors(&self) -> Option<u32> {
        platform::processors().or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .and_then(|count| u32::try_from(count.get()).ok())
        })
    }

    fn cpu_times(&self) -> Option<(u64, u64)> {
        platform::cpu_times()
    }

    fn memory(&self) -> Option<(u64, u64)> {
        platform::memory()
    }

    fn volume(&self, path: &Path) -> Option<Volume> {
        // A shared folder's worktrees may not exist yet: they will be on its parent's volume.
        volume_of(path.ancestors().find(|folder| folder.exists())?)
    }

    fn size(&self, path: &Path) -> u64 {
        folder_size(path)
    }
}

pub(crate) fn folder_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // A directory entry's metadata is the link's own, so links aren't followed.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[cfg(unix)]
fn volume_of(path: &Path) -> Option<Volume> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let device = std::fs::metadata(path).ok()?.dev();
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs is plain numbers, for which all zeroes is a valid value.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: name is a NUL-terminated path and stat is writable storage for the answer.
    if unsafe { libc::statvfs(name.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    // The fields' types differ between platforms.
    #[allow(clippy::unnecessary_cast)]
    let (block, free, total) = (
        stat.f_frsize as u64,
        stat.f_bavail as u64,
        stat.f_blocks as u64,
    );
    Some(Volume {
        id: device.to_string(),
        free: free.saturating_mul(block),
        total: total.saturating_mul(block),
    })
}

#[cfg(windows)]
fn volume_of(path: &Path) -> Option<Volume> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(path: *const u16, volume: *mut u16, length: u32) -> i32;
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut root = [0u16; 1024];
    // SAFETY: wide is NUL-terminated and root is writable for the length given.
    if unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let (mut free, mut total, mut all_free) = (0u64, 0u64, 0u64);
    // SAFETY: root holds the NUL-terminated volume path just written; each output is a
    // writable ULARGE_INTEGER.
    if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, &mut all_free) } == 0 {
        return None;
    }
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    Some(Volume {
        id: String::from_utf16_lossy(&root[..end]),
        free,
        total,
    })
}

#[cfg(not(any(unix, windows)))]
fn volume_of(_path: &Path) -> Option<Volume> {
    None
}

#[cfg(target_os = "linux")]
mod platform {
    pub(super) fn processors() -> Option<u32> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let count = stat
            .lines()
            .filter(|line| {
                line.strip_prefix("cpu")
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            })
            .count();
        u32::try_from(count).ok().filter(|&count| count > 0)
    }

    pub(super) fn cpu_times() -> Option<(u64, u64)> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let line = stat.lines().next()?.strip_prefix("cpu ")?;
        // user, nice, system, idle, iowait, irq, softirq and steal: guest time is in user.
        let ticks: Vec<u64> = line
            .split_whitespace()
            .take(8)
            .map(|ticks| ticks.parse().unwrap_or(0))
            .collect();
        let all: u64 = ticks.iter().sum();
        let idle = ticks.iter().skip(3).take(2).sum::<u64>();
        Some((all.saturating_sub(idle), all))
    }

    pub(super) fn memory() -> Option<(u64, u64)> {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let field = |name: &str| {
            info.lines().find_map(|line| {
                let kib = line.strip_prefix(name)?.strip_prefix(':')?;
                let kib: u64 = kib.trim().strip_suffix("kB")?.trim().parse().ok()?;
                Some(kib.saturating_mul(1024))
            })
        };
        Some((field("MemTotal")?, field("MemAvailable")?))
    }
}

#[cfg(windows)]
mod platform {
    /// MEMORYSTATUSEX.
    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatus {
        length: u32,
        _load: u32,
        total_physical: u64,
        available_physical: u64,
        _page_file_and_virtual: [u64; 5],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetActiveProcessorCount(group: u16) -> u32;
        fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    }

    const ALL_PROCESSOR_GROUPS: u16 = 0xffff;

    pub(super) fn processors() -> Option<u32> {
        // SAFETY: it takes and returns plain numbers.
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        (count > 0).then_some(count)
    }

    pub(super) fn cpu_times() -> Option<(u64, u64)> {
        let (mut idle, mut kernel, mut user) = (0u64, 0u64, 0u64);
        // SAFETY: each output is a writable FILETIME.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        // Kernel time includes the idle time.
        let all = kernel.saturating_add(user);
        Some((all.saturating_sub(idle), all))
    }

    pub(super) fn memory() -> Option<(u64, u64)> {
        let mut status = MemoryStatus {
            length: size_of::<MemoryStatus>() as u32,
            ..MemoryStatus::default()
        };
        // SAFETY: status has MEMORYSTATUSEX's layout, with its length set.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return None;
        }
        Some((status.total_physical, status.available_physical))
    }
}

/// Elsewhere only the logical processors and disk space are known.
#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    pub(super) fn processors() -> Option<u32> {
        None
    }

    pub(super) fn cpu_times() -> Option<(u64, u64)> {
        None
    }

    pub(super) fn memory() -> Option<(u64, u64)> {
        None
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    pub(crate) const GIB: u64 = super::GIB;

    /// `tenths` of a GiB in bytes, rounded up, so it shows as that many tenths.
    pub(crate) fn tenths(tenths: u64) -> u64 {
        (tenths * GIB).div_ceil(10)
    }

    /// What the fake machine has. Any path is on a 500 GiB volume with 400 GiB free unless
    /// `volumes` says otherwise.
    #[derive(Clone)]
    pub(crate) struct Readings {
        pub processors: u32,
        /// Percent of processor time in use since the last reading.
        pub cpu: u64,
        /// Total and available memory.
        pub memory: (u64, u64),
        /// (folder, free, total) of the volumes holding these folders, the innermost first.
        pub volumes: Vec<(PathBuf, u64, u64)>,
        /// The bytes in any folder `sizes` doesn't name.
        pub size: u64,
        /// (folder, bytes) of folders of other sizes.
        pub sizes: Vec<(PathBuf, u64)>,
        /// A volume whose free space shrinks as files are written under its folder.
        pub disk: Option<FakeDisk>,
    }

    /// A volume of `total` bytes holding `root`, with `free` bytes free when `root` is
    /// empty, and `per_byte` bytes less for each byte of the files in it.
    #[derive(Clone)]
    pub(crate) struct FakeDisk {
        pub root: PathBuf,
        pub total: u64,
        pub free: u64,
        pub per_byte: u64,
    }

    impl Default for Readings {
        fn default() -> Self {
            Self {
                processors: 8,
                cpu: 10,
                memory: (16 * GIB, 12 * GIB),
                volumes: Vec::new(),
                size: 0,
                sizes: Vec::new(),
                disk: None,
            }
        }
    }

    #[derive(Clone, Default)]
    pub(crate) struct Fake {
        readings: Arc<Mutex<Readings>>,
        cpu: Arc<Mutex<(u64, u64)>>,
    }

    impl Fake {
        /// A fake machine with plenty of everything, and a gauge reading it.
        pub(crate) fn gauge() -> (Self, Arc<Gauge>) {
            let fake = Self::default();
            let gauge = Gauge::new(fake.clone());
            (fake, gauge)
        }

        pub(crate) fn set(&self, change: impl FnOnce(&mut Readings)) {
            change(&mut self.readings.lock().unwrap());
        }
    }

    impl Probe for Fake {
        fn processors(&self) -> Option<u32> {
            Some(self.readings.lock().unwrap().processors)
        }

        fn cpu_times(&self) -> Option<(u64, u64)> {
            let busy = self.readings.lock().unwrap().cpu;
            let mut times = self.cpu.lock().unwrap();
            *times = (times.0 + busy, times.1 + 100);
            Some(*times)
        }

        fn memory(&self) -> Option<(u64, u64)> {
            Some(self.readings.lock().unwrap().memory)
        }

        fn volume(&self, path: &Path) -> Option<Volume> {
            let readings = self.readings.lock().unwrap();
            if let Some(disk) = &readings.disk
                && path.starts_with(&disk.root)
            {
                let used = folder_size(&disk.root).saturating_mul(disk.per_byte);
                return Some(Volume {
                    id: disk.root.display().to_string(),
                    free: disk.free.saturating_sub(used),
                    total: disk.total,
                });
            }
            let (id, free, total) = readings
                .volumes
                .iter()
                .find(|(folder, _, _)| path.starts_with(folder))
                .map(|(folder, free, total)| (folder.display().to_string(), *free, *total))
                .unwrap_or_else(|| ("default".to_owned(), 400 * GIB, 500 * GIB));
            Some(Volume { id, free, total })
        }

        fn size(&self, path: &Path) -> u64 {
            let readings = self.readings.lock().unwrap();
            readings
                .sizes
                .iter()
                .find(|(folder, _)| folder == path)
                .map_or(readings.size, |(_, bytes)| *bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Fake, GIB, tenths};
    use super::*;

    async fn later(seconds: u64) {
        tokio::time::advance(Duration::from_secs(seconds)).await;
    }

    /// Reads until the worktrees' size measured on its own thread is `bytes`.
    fn size_settles(gauge: &Arc<Gauge>, home: &Path, worktrees: &Path, bytes: u64) {
        for _ in 0..500 {
            if gauge.read(home, Some(worktrees)).worktrees_size == Some(bytes) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the worktrees' size never became {bytes}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_report_gives_processors_memory_disks_and_worktree_size_as_numbers_only() {
        let root = tempfile::tempdir().unwrap();
        let (home, worktrees) = (root.path().join("home"), root.path().join("worktrees"));
        for share in ["app", "docs"] {
            std::fs::create_dir_all(worktrees.join(share)).unwrap();
        }
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| {
            r.memory = (16 * GIB, 6 * GIB);
            r.volumes = vec![
                (worktrees.join("docs"), 30 * GIB, 100 * GIB),
                (worktrees.clone(), 200 * GIB, 1000 * GIB),
            ];
            r.size = 7 * GIB;
        });

        let report = gauge.read(&home, Some(&worktrees));
        assert_eq!(report.processors, Some(8));
        assert_eq!(report.memory_total, Some(16 * GIB));
        assert_eq!(report.memory_available, Some(6 * GIB));
        assert_eq!(report.cpu_percent, None, "no minute measured yet");
        assert_eq!(
            report.home_disk,
            Some(DiskSpace {
                free: 400 * GIB,
                total: 500 * GIB
            })
        );
        // The app share's worktrees share the worktrees folder's volume: it is listed once.
        assert_eq!(
            report.worktree_disks,
            [
                DiskSpace {
                    free: 200 * GIB,
                    total: 1000 * GIB
                },
                DiskSpace {
                    free: 30 * GIB,
                    total: 100 * GIB
                },
            ]
        );
        size_settles(&gauge, &home, &worktrees, 7 * GIB);

        let json = serde_json::to_string(&gauge.read(&home, Some(&worktrees))).unwrap();
        let folder = root.path().file_name().unwrap().to_str().unwrap();
        assert!(!json.contains(folder), "{json}");
        assert!(!json.contains("app") && !json.contains("docs"), "{json}");
    }

    #[tokio::test(start_paused = true)]
    async fn readings_are_taken_at_most_every_30_seconds_and_sizes_every_10_minutes() {
        let root = tempfile::tempdir().unwrap();
        let (home, worktrees) = (root.path().join("home"), root.path().join("worktrees"));
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.size = 7 * GIB);
        let available = || gauge.read(&home, None).memory_available;
        assert_eq!(available(), Some(12 * GIB));
        size_settles(&gauge, &home, &worktrees, 7 * GIB);

        fake.set(|r| {
            r.memory.1 = 3 * GIB;
            r.size = 9 * GIB;
        });
        later(29).await;
        assert_eq!(available(), Some(12 * GIB));
        later(1).await;
        assert_eq!(available(), Some(3 * GIB));

        later(9 * 60).await;
        let report = gauge.read(&home, Some(&worktrees));
        assert_eq!(
            report.worktrees_size,
            Some(7 * GIB),
            "measured under 10 minutes ago"
        );
        later(30).await;
        size_settles(&gauge, &home, &worktrees, 9 * GIB);
    }

    #[tokio::test(start_paused = true)]
    async fn processor_use_is_a_one_minute_average_once_a_minute_is_measured() {
        let (fake, gauge) = Fake::gauge();
        let home = Path::new("home");
        let cpu = || gauge.read(home, None).cpu_percent;
        fake.set(|r| r.cpu = 100);
        assert_eq!(cpu(), None);
        later(30).await;
        assert_eq!(cpu(), None, "half a minute isn't a minute");
        fake.set(|r| r.cpu = 40);
        later(30).await;
        assert_eq!(cpu(), Some(70));
        later(30).await;
        assert_eq!(
            cpu(),
            Some(40),
            "the first half minute is over a minute ago"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn memory_under_its_floor_holds_tasks_and_checks_until_it_clears() {
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.memory = (16 * GIB, tenths(14)));
        let why = "waiting for memory: 1.4 GiB available, the floor is 2 GiB";
        assert_eq!(gauge.hold(Work::Task, &[]).as_deref(), Some(why));
        assert_eq!(gauge.hold(Work::Check, &[]).as_deref(), Some(why));

        // On a bigger machine a tenth of its memory is the floor.
        fake.set(|r| r.memory = (64 * GIB, 6 * GIB));
        later(30).await;
        assert_eq!(
            gauge.hold(Work::Task, &[]).as_deref(),
            Some("waiting for memory: 6 GiB available, the floor is 6.4 GiB")
        );
        fake.set(|r| r.memory = (64 * GIB, 7 * GIB));
        later(30).await;
        assert_eq!(gauge.hold(Work::Task, &[]), None);
        assert_eq!(gauge.hold(Work::Check, &[]), None);
    }

    #[tokio::test(start_paused = true)]
    async fn free_disk_under_its_floor_holds_tasks_and_checks_until_it_clears() {
        let (fake, gauge) = Fake::gauge();
        let (home, work) = (PathBuf::from("home"), PathBuf::from("work"));
        let volumes = [home, work.clone()];
        fake.set(|r| r.volumes = vec![(work.clone(), tenths(82), 50 * GIB)]);
        let why = "waiting for disk space: 8.2 GiB free, the floor is 10 GiB";
        assert_eq!(gauge.hold(Work::Task, &volumes).as_deref(), Some(why));
        assert_eq!(gauge.hold(Work::Check, &volumes).as_deref(), Some(why));
        assert_eq!(
            gauge.hold(Work::Task, &volumes[..1]),
            None,
            "another volume"
        );

        // On a bigger volume a tenth of it is the floor.
        fake.set(|r| r.volumes = vec![(work.clone(), 40 * GIB, 500 * GIB)]);
        later(30).await;
        assert_eq!(
            gauge.hold(Work::Task, &volumes).as_deref(),
            Some("waiting for disk space: 40 GiB free, the floor is 50 GiB")
        );
        fake.set(|r| r.volumes = vec![(work.clone(), 60 * GIB, 500 * GIB)]);
        later(30).await;
        assert_eq!(gauge.hold(Work::Task, &volumes), None);
        assert_eq!(gauge.hold(Work::Check, &volumes), None);
    }

    #[tokio::test(start_paused = true)]
    async fn busy_processors_hold_checks_but_not_tasks_until_the_minute_clears() {
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.cpu = 95);
        assert_eq!(gauge.hold(Work::Check, &[]), None, "no minute measured yet");
        later(30).await;
        assert_eq!(gauge.hold(Work::Check, &[]), None);
        later(30).await;
        assert_eq!(
            gauge.hold(Work::Check, &[]).as_deref(),
            Some("waiting for the processors: 95% busy over the last minute, the ceiling is 90%")
        );
        assert_eq!(gauge.hold(Work::Task, &[]), None);

        fake.set(|r| r.cpu = 50);
        later(30).await;
        assert_eq!(
            gauge.hold(Work::Check, &[]),
            None,
            "73% over the last minute"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_agents_limits_set_the_floors_and_ceiling_in_place_of_the_defaults() {
        let (fake, gauge) = Fake::gauge();
        let work = PathBuf::from("work");
        fake.set(|r| {
            r.memory = (16 * GIB, 3 * GIB);
            r.volumes = vec![(work.clone(), 15 * GIB, 100 * GIB)];
            r.cpu = 80;
        });
        let volumes = [work];
        let hold = |work, limits: ResourceLimits| gauge.hold_with(work, &volumes, &limits);
        assert_eq!(hold(Work::Task, ResourceLimits::default()), None);
        let memory = ResourceLimits {
            memory_floor: Some(4 * GIB),
            ..ResourceLimits::default()
        };
        assert_eq!(
            hold(Work::Task, memory).as_deref(),
            Some("waiting for memory: 3 GiB available, the floor is 4 GiB")
        );
        let disk = ResourceLimits {
            disk_floor: Some(20 * GIB),
            ..ResourceLimits::default()
        };
        assert_eq!(
            hold(Work::Check, disk).as_deref(),
            Some("waiting for disk space: 15 GiB free, the floor is 20 GiB")
        );

        later(30).await;
        later(30).await;
        let cpu = ResourceLimits {
            cpu_ceiling: Some(75),
            ..ResourceLimits::default()
        };
        assert_eq!(hold(Work::Check, ResourceLimits::default()), None);
        assert_eq!(
            hold(Work::Check, cpu).as_deref(),
            Some("waiting for the processors: 80% busy over the last minute, the ceiling is 75%")
        );
        assert_eq!(hold(Work::Task, cpu), None);
    }

    #[test]
    fn sizes_are_read_in_binary_and_decimal_units() {
        assert_eq!(parse_size("4GiB"), Ok(4 << 30));
        assert_eq!(parse_size("500 MiB"), Ok(500 << 20));
        assert_eq!(parse_size("20g"), Ok(20 << 30));
        assert_eq!(parse_size("1.5TB"), Ok(1_500_000_000_000));
        assert_eq!(parse_size("2 gb"), Ok(2_000_000_000));
        assert_eq!(parse_size("4096"), Ok(4096));
        for bad in ["", "GiB", "-1G", "4 parsecs", "1.2.3G"] {
            assert!(parse_size(bad).is_err(), "{bad:?}");
        }
    }
}
