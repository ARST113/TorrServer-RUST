//! Host limits and secrets shared by the desktop daemon and the Android TV
//! server, so both hosts start the engine under the same rules.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use seedpipe_engine::MetaStore;
use seedpipe_httpd::{HostSample, HostSampler};

/// The soft open-file limit, when the platform has one.
#[cfg(unix)]
pub fn fd_limit() -> Option<u64> {
    use rustix::process::{Resource, getrlimit};
    getrlimit(Resource::Nofile).current
}

/// The soft open-file limit, when the platform has one.
#[cfg(not(unix))]
pub fn fd_limit() -> Option<u64> {
    None
}

/// The soft open-file limit `raise_fd_limit` aims for. macOS accepts it whatever
/// its hard limit says (it is OPEN_MAX there), it lets a torrent keep a few
/// thousand peers, and it stays small for children such as `--exec` players,
/// which inherit it.
#[cfg(any(unix, test))]
const FD_TARGET: u64 = 10_240;

/// Raise the soft open-file limit toward the hard limit (up to `FD_TARGET`): the
/// usual soft defaults, 256 on macOS and 1024 on Linux, would cap the peers per
/// torrent at 64 and 256. Never lowers it. Returns the soft limit in force after.
#[cfg(unix)]
pub fn raise_fd_limit() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    let Some(want) = fd_target(limit.current, limit.maximum) else {
        return limit.current;
    };
    let raised = Rlimit {
        current: Some(want),
        maximum: limit.maximum,
    };
    match setrlimit(Resource::Nofile, raised) {
        Ok(()) => Some(want),
        Err(_) => limit.current,
    }
}

/// Raise the soft open-file limit; nothing to do where there is none.
#[cfg(not(unix))]
pub fn raise_fd_limit() -> Option<u64> {
    None
}

/// The soft limit to ask for, given the current soft and hard limits (`None`
/// means unlimited), or `None` to keep the current one.
#[cfg(any(unix, test))]
fn fd_target(current: Option<u64>, maximum: Option<u64>) -> Option<u64> {
    let want = maximum.map_or(FD_TARGET, |hard| hard.min(FD_TARGET));
    current.filter(|&soft| soft < want).map(|_| want)
}

/// This machine's name for a LAN listing (DLNA's friendly name): the first
/// label of the host name, or `seedpipe` when there is none.
#[cfg(feature = "dlna")]
pub fn machine_name() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(unix))]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let label = name.split('.').next().unwrap_or_default().trim();
    if label.is_empty() || label == "localhost" {
        "seedpipe".to_owned()
    } else {
        label.to_owned()
    }
}

/// `requested` peers per torrent, capped to what the descriptor limit allows.
pub fn peer_limit(requested: usize) -> usize {
    // Leave descriptor headroom for HTTP, UDP and in-progress connections.
    fd_limit().map_or(requested, |limit| {
        requested.min(usize::try_from(limit / 4).unwrap_or(usize::MAX))
    })
}

/// Most memory cache this host should use: a quarter of its RAM (MemTotal in
/// /proc/meminfo), never below 32 MiB. `None` where RAM cannot be read. A saved
/// cache larger than this would get the app killed on a small TV at every start.
pub fn cache_limit() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    mem_total(&info).map(cache_limit_of)
}

fn cache_limit_of(mem_total: u64) -> u64 {
    (mem_total / 4).max(32 << 20)
}

/// Physical memory and, where the platform has a cheap figure for it, the
/// memory available without swapping (MemAvailable on Linux, the available
/// physical memory on Windows, the kernel's free-memory level on macOS), in
/// bytes. On Linux the cgroup v2 memory limits of the process's own cgroup and
/// its ancestors (a container's `--memory`, a systemd unit's `MemoryMax=`)
/// bound both.
pub fn memory() -> (Option<u64>, Option<u64>) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let (total, available) = std::fs::read_to_string("/proc/meminfo")
            .map_or((None, None), |info| {
                (mem_total(&info), meminfo_bytes(&info, "MemAvailable"))
            });
        let own = std::fs::read_to_string("/proc/self/cgroup").ok();
        cgroup_dirs(own.as_deref())
            .iter()
            .fold((total, available), |(total, available), dir| {
                let read = |name| std::fs::read_to_string(format!("{dir}/{name}")).ok();
                within_cgroup(
                    total,
                    available,
                    read("memory.max").as_deref(),
                    read("memory.current").as_deref(),
                )
            })
    }
    #[cfg(target_os = "macos")]
    {
        let total = macos::mem_size();
        (
            total,
            total.zip(macos::free_percent()).map(|(t, p)| t / 100 * p),
        )
    }
    #[cfg(windows)]
    {
        windows::memory()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    )))]
    {
        (None, None)
    }
}

/// The cgroup v2 directories whose memory limits bind this process, its own
/// first and then each ancestor up to the root, from the text of
/// `/proc/self/cgroup` (the `0::/path` line). Only the root without it, or for
/// a path outside the cgroup namespace (`..`).
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn cgroup_dirs(own: Option<&str>) -> Vec<String> {
    const ROOT: &str = "/sys/fs/cgroup";
    let path = own
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix("0::")))
        .map(str::trim)
        .filter(|p| p.starts_with('/') && !p.split('/').any(|part| part == ".."))
        .unwrap_or("/");
    let mut dirs = Vec::new();
    let mut at = path.trim_end_matches('/');
    while !at.is_empty() {
        dirs.push(format!("{ROOT}{at}"));
        at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    dirs.push(ROOT.to_owned());
    dirs
}

/// Bound [`memory`]'s figures by a cgroup v2 limit: `max` and `current` are
/// the text of `memory.max` ("max" when unlimited) and `memory.current`.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn within_cgroup(
    total: Option<u64>,
    available: Option<u64>,
    max: Option<&str>,
    current: Option<&str>,
) -> (Option<u64>, Option<u64>) {
    let Some(limit) = max.and_then(|m| m.trim().parse::<u64>().ok()) else {
        return (total, available);
    };
    let used = current.and_then(|c| c.trim().parse::<u64>().ok());
    let left = used.map(|u| limit.saturating_sub(u));
    (
        Some(total.map_or(limit, |t| t.min(limit))),
        match (available, left) {
            (Some(a), Some(l)) => Some(a.min(l)),
            (a, l) => a.or(l),
        },
    )
}

/// Free memory kept out of the desktop cache burst's reach.
const BURST_KEEP_FREE: u64 = 1 << 30;

/// The allowance moves in steps this large, so small swings in what the host
/// reports do not move the cap on every reading.
const BURST_STEP: u64 = 16 << 20;

/// What the desktop daemon lets the cache burst use above the configured cache
/// ([`seedpipe_engine::Engine::set_burst_allowance`]), from [`memory`] and the
/// `held` bytes the burst holds above the configured cache now: half of what
/// would be available without the burst beyond 1 GiB, so that with the whole
/// allowance in use at least 1 GiB stays available (more when there is more
/// to spare), rounded down to 16 MiB. The burst's own memory is added back so
/// that growing does not by itself shrink the allowance on the next reading
/// (no flapping). An eighth of the RAM where nothing says what is available;
/// nothing on a host under 2 GiB. `None` when the RAM cannot be read (the
/// watcher then grants nothing). The configured burst (256 MiB by default)
/// caps it in any case.
pub fn burst_allowance_of(total: Option<u64>, available: Option<u64>, held: u64) -> Option<u64> {
    let allowance = match (total, available) {
        (Some(total), _) if total < 2 << 30 => 0,
        (_, Some(available)) => {
            available
                .saturating_add(held)
                .saturating_sub(BURST_KEEP_FREE)
                / 2
        }
        (Some(total), None) => total / 8,
        (None, None) => return None,
    };
    Some(allowance / BURST_STEP * BURST_STEP)
}

/// How often [`watch_burst_allowance`] measures memory.
const BURST_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Keep `engine`'s cache burst allowance in step with the host's free memory
/// ([`burst_allowance_of`]), at once and then every 5 s until `stop` turns
/// true or is dropped: it grows while memory is plentiful and shrinks (the
/// engine evicts down at once) as soon as it gets tight; memory that cannot be
/// read allows nothing. Returns at once when the engine has no burst
/// configured.
pub async fn watch_burst_allowance(
    engine: seedpipe_engine::Engine,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let config = engine.config();
    if config.cache_burst_bytes <= config.cache_bytes {
        return;
    }
    let mut tick = tokio::time::interval(BURST_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last = None;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|stopped| *stopped) => return,
        }
        let (total, available) = memory();
        let burst = engine.burst_status();
        let held = burst.cap.saturating_sub(burst.base);
        // Memory that cannot be measured grants nothing.
        let allowance = burst_allowance_of(total, available, held).unwrap_or(0);
        if last != Some(allowance) {
            engine.set_burst_allowance(allowance);
            last = Some(allowance);
        }
    }
}

/// MemTotal in bytes from /proc/meminfo text ("MemTotal:  2048000 kB").
fn mem_total(meminfo: &str) -> Option<u64> {
    meminfo_bytes(meminfo, "MemTotal")
}

/// A `kB` field of /proc/meminfo, in bytes.
fn meminfo_bytes(meminfo: &str, key: &str) -> Option<u64> {
    kib_bytes(
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?,
    )
}

/// "  1953124 kB" -> bytes.
fn kib_bytes(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let kib: u64 = parts.next()?.parse().ok()?;
    (parts.next() == Some("kB")).then_some(())?;
    kib.checked_mul(1024)
}

static STARTED: OnceLock<SystemTime> = OnceLock::new();

/// Remember when this process started, for `process_start_time_seconds`. Call it
/// first thing in `main` (or the JNI start path); later calls keep the first time.
pub fn mark_start() {
    STARTED.get_or_init(SystemTime::now);
}

/// [`sample`] for the desktop daemon, which does not cap its cache by host memory
/// and so reports no `seedpipe_host_cache_limit_bytes`.
pub fn daemon_sample() -> HostSample {
    HostSample {
        cache_limit_bytes: None,
        ..sample()
    }
}

/// Process and host figures for `/metrics`, read on every scrape; whatever this
/// platform cannot report stays `None` (and is omitted).
///
/// It runs inside the async handler without `spawn_blocking`: every source is
/// kernel memory and never blocks on I/O in practice. On Linux and Android it is
/// three small /proc reads into one reused buffer plus a scan of /proc/self/fd;
/// on macOS a scan of /dev/fd, `getrlimit`, `proc_pidinfo` (the task info),
/// `getrusage` and one `sysctl`; on Windows four calls on the process
/// pseudo-handle and one for the memory status.
/// The cache limit is reported only where [`cache_limit`] reads it (Linux and
/// Android), since only the TV app applies it; see [`daemon_sample`].
pub fn sample() -> HostSample {
    let sample = HostSample {
        open_fds: open_fds(),
        max_fds: fd_limit(),
        start_time_seconds: STARTED
            .get()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64()),
        ..HostSample::default()
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let sample = proc_sample(sample);
    #[cfg(target_os = "macos")]
    let sample = macos::sample(sample);
    #[cfg(windows)]
    let sample = windows::sample(sample);
    sample
}

/// [`sample`] plus the free space on `state_dir`'s file system (one `statvfs`
/// per scrape), so `seedpipe doctor` can check a daemon's disk from afar.
pub fn sampler(state_dir: Option<PathBuf>) -> HostSampler {
    Arc::new(move || HostSample {
        state_free_bytes: state_dir.as_deref().and_then(free_space),
        ..sample()
    })
}

/// [`sampler`] for the desktop daemon: [`daemon_sample`] (no cache limit) plus
/// the free space on `state_dir`'s file system.
pub fn daemon_sampler(state_dir: Option<PathBuf>) -> HostSampler {
    Arc::new(move || HostSample {
        state_free_bytes: state_dir.as_deref().and_then(free_space),
        ..daemon_sample()
    })
}

/// Free bytes an unprivileged writer has on the file system holding `dir`.
#[cfg(unix)]
pub fn free_space(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Free bytes the caller may use on the volume holding `dir`
/// (`GetDiskFreeSpaceExW`, which honours disk quotas).
#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    windows::free_space(dir)
}

/// Free bytes on `dir`'s file system: not read on this platform.
#[cfg(not(any(unix, windows)))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// Seconds from a whole part and microseconds (a `timeval`).
#[cfg(any(target_os = "macos", test))]
fn timeval_secs(secs: i64, micros: i64) -> f64 {
    secs as f64 + micros as f64 / 1e6
}

/// Seconds from a Windows `FILETIME` duration (100 ns units in two halves).
#[cfg(any(windows, test))]
fn filetime_secs(high: u32, low: u32) -> f64 {
    ((u64::from(high) << 32) | u64::from(low)) as f64 / 1e7
}

/// Task memory and threads from `proc_pidinfo(PROC_PIDTASKINFO)` (the kernel's
/// task info for this process), CPU time and the resident high-water mark from
/// `getrusage`, and physical memory from the `hw.memsize` sysctl. macOS has no
/// cheap equivalent of MemAvailable, so that gauge stays out; the kernel's
/// coarser free-memory percent ([`macos::free_percent`]) only sizes the cache
/// burst ([`memory`]).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos {
    use std::mem::{MaybeUninit, size_of};

    use seedpipe_httpd::HostSample;

    pub(super) fn sample(mut sample: HostSample) -> HostSample {
        if let Some(task) = task_info() {
            sample.resident_memory_bytes = Some(task.pti_resident_size);
            sample.virtual_memory_bytes = Some(task.pti_virtual_size);
            sample.threads = u64::try_from(task.pti_threadnum).ok();
        }
        if let Some(usage) = rusage() {
            let user = super::timeval_secs(usage.ru_utime.tv_sec, usage.ru_utime.tv_usec.into());
            let system = super::timeval_secs(usage.ru_stime.tv_sec, usage.ru_stime.tv_usec.into());
            sample.cpu_seconds = Some(user + system);
            // In bytes on macOS (kilobytes on Linux).
            sample.resident_memory_peak_bytes = u64::try_from(usage.ru_maxrss).ok();
        }
        sample.memory_total_bytes = mem_size();
        sample
    }

    fn task_info() -> Option<libc::proc_taskinfo> {
        let pid = libc::c_int::try_from(std::process::id()).ok()?;
        let len = libc::c_int::try_from(size_of::<libc::proc_taskinfo>()).ok()?;
        let mut info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
        // SAFETY: the buffer is `len` writable bytes; the call writes at most that
        // and returns how many it wrote.
        let wrote = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                len,
            )
        };
        // SAFETY: all-zero is a valid proc_taskinfo (plain integers), and the kernel
        // filled all of it.
        (wrote == len).then(|| unsafe { info.assume_init() })
    }

    fn rusage() -> Option<libc::rusage> {
        let mut usage = MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `usage` is a writable rusage.
        let ok = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0;
        // SAFETY: getrusage filled it on success.
        ok.then(|| unsafe { usage.assume_init() })
    }

    pub(super) fn mem_size() -> Option<u64> {
        let mut bytes = 0u64;
        let mut len = size_of::<u64>();
        // SAFETY: a NUL-terminated name and an 8-byte output buffer whose size is
        // passed in `len`; nothing is written to the kernel.
        let ok = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut bytes).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (ok && len == size_of::<u64>()).then_some(bytes)
    }

    /// The percent of physical memory the kernel counts as available
    /// (`kern.memorystatus_level`: free, inactive and purgeable pages, what
    /// `memory_pressure` reports as "System-wide memory free percentage").
    pub(super) fn free_percent() -> Option<u64> {
        let mut percent: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>();
        // SAFETY: as in `mem_size`, with a 4-byte output buffer.
        let ok = unsafe {
            libc::sysctlbyname(
                c"kern.memorystatus_level".as_ptr(),
                (&raw mut percent).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (ok && len == size_of::<libc::c_int>())
            .then(|| u64::try_from(percent).ok())
            .flatten()
            .map(|p| p.min(100))
    }
}

/// Working set and its peak (`GetProcessMemoryInfo`), handles as open
/// descriptors (`GetProcessHandleCount`, as Prometheus' own clients report them
/// on Windows), CPU time (`GetProcessTimes`) and physical memory
/// (`GlobalMemoryStatusEx`). Virtual size, threads and a descriptor limit have
/// no cheap or meaningful Windows reading and stay out.
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use std::mem::size_of;

    use seedpipe_httpd::HostSample;
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetCurrentProcess, GetProcessHandleCount, GetProcessTimes},
        },
    };

    pub(super) fn free_space(dir: &std::path::Path) -> Option<u64> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        // As statvfs on Unix: nothing for a path that is not a directory.
        if !dir.is_dir() {
            return None;
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0u64;
        // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the
        // call; `available` is a writable u64; the other outputs may be null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(available)
    }

    pub(super) fn sample(mut sample: HostSample) -> HostSample {
        // SAFETY: returns a pseudo-handle that needs no closing.
        let process = unsafe { GetCurrentProcess() };

        // SAFETY: all-zero is a valid PROCESS_MEMORY_COUNTERS (plain integers).
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        counters.cb = cb;
        // SAFETY: `counters` is `cb` writable bytes.
        if unsafe { GetProcessMemoryInfo(process, &mut counters, cb) } != 0 {
            sample.resident_memory_bytes = Some(counters.WorkingSetSize as u64);
            sample.resident_memory_peak_bytes = Some(counters.PeakWorkingSetSize as u64);
        }

        let mut handles = 0u32;
        // SAFETY: `handles` is a writable u32.
        if unsafe { GetProcessHandleCount(process, &mut handles) } != 0 {
            sample.open_fds = Some(handles.into());
        }

        let zero = || FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero(), zero(), zero(), zero());
        // SAFETY: four writable FILETIMEs.
        let timed =
            unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
        if timed != 0 {
            let kernel = super::filetime_secs(kernel.dwHighDateTime, kernel.dwLowDateTime);
            let user = super::filetime_secs(user.dwHighDateTime, user.dwLowDateTime);
            sample.cpu_seconds = Some(kernel + user);
        }

        (sample.memory_total_bytes, sample.memory_available_bytes) = memory();
        sample
    }

    /// Physical memory and what of it is available, from `GlobalMemoryStatusEx`.
    pub(super) fn memory() -> (Option<u64>, Option<u64>) {
        // SAFETY: all-zero is a valid MEMORYSTATUSEX (plain integers).
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` is writable and its length field is set.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            (Some(status.ullTotalPhys), Some(status.ullAvailPhys))
        } else {
            (None, None)
        }
    }
}

/// Open descriptors: entries of the per-process descriptor directory, minus the
/// one the scan itself holds open. O(descriptors); `None` without such a directory.
fn open_fds() -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const DIR: &str = "/proc/self/fd";
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const DIR: &str = "/dev/fd";
    let entries = std::fs::read_dir(DIR).ok()?.count();
    Some(u64::try_from(entries).ok()?.saturating_sub(1))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn proc_sample(mut sample: HostSample) -> HostSample {
    use std::io::Read as _;
    // Each of these files is under 2 KiB; one buffer serves all three.
    let mut buf = String::with_capacity(4096);
    let read = |path: &str, buf: &mut String| {
        buf.clear();
        std::fs::File::open(path)
            .and_then(|mut f| f.read_to_string(buf))
            .is_ok()
    };
    if read("/proc/self/status", &mut buf) {
        let status = parse_status(&buf);
        sample.resident_memory_bytes = status.rss;
        sample.resident_memory_peak_bytes = status.peak;
        sample.virtual_memory_bytes = status.vsize;
        sample.threads = status.threads;
    }
    if read("/proc/self/stat", &mut buf) {
        let hz = rustix::param::clock_ticks_per_second();
        sample.cpu_seconds = cpu_ticks(&buf)
            .filter(|_| hz > 0)
            .map(|ticks| ticks as f64 / hz as f64);
    }
    if read("/proc/meminfo", &mut buf) {
        sample.memory_total_bytes = mem_total(&buf);
        sample.memory_available_bytes = meminfo_bytes(&buf, "MemAvailable");
        sample.cache_limit_bytes = sample.memory_total_bytes.map(cache_limit_of);
    }
    sample
}

/// The /proc/self/status fields tier 4 reports, in bytes (threads as a count).
#[cfg(any(target_os = "linux", target_os = "android", test))]
#[derive(Debug, Default, PartialEq)]
struct Status {
    rss: Option<u64>,
    peak: Option<u64>,
    vsize: Option<u64>,
    threads: Option<u64>,
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key {
            "VmRSS" => status.rss = kib_bytes(value),
            "VmHWM" => status.peak = kib_bytes(value),
            "VmSize" => status.vsize = kib_bytes(value),
            "Threads" => status.threads = value.trim().parse().ok(),
            _ => {}
        }
    }
    status
}

/// utime + stime, in clock ticks, from /proc/self/stat. The command name in
/// field 2 may hold spaces and parentheses, so fields count from the last ')'.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn cpu_ticks(stat: &str) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    // After the name: field 3 (state) first; utime and stime are fields 14, 15.
    let mut fields = rest.split_whitespace().skip(11);
    let utime: u64 = fields.next()?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    utime.checked_add(stime)
}

/// The stored playback secret, created on first use. Signing keys derived from
/// it keep playback links valid across engine restarts.
pub fn playback_secret(store: &dyn MetaStore) -> Result<Vec<u8>, String> {
    const KEY: &str = "playback_secret";
    if let Some(secret) = store.get_value(KEY).map_err(|e| e.to_string())?
        && secret.len() == 32
    {
        return Ok(secret);
    }
    let secret =
        seedpipe_httpd::random_secret().ok_or("no random source for the playback secret")?;
    store
        .put_value(KEY, &secret)
        .map_err(|e| format!("cannot store the playback secret: {e}"))?;
    Ok(secret.to_vec())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use seedpipe_engine::MemStore;

    #[test]
    fn the_sampler_reports_state_directory_space() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let free = sampler(Some(dir.path().to_owned()))().state_free_bytes;
        assert_eq!(free.is_some(), cfg!(any(unix, windows)), "{free:?}");
        assert_eq!(sampler(None)().state_free_bytes, None);
        let gone = dir.path().join("missing");
        assert_eq!(sampler(Some(gone))().state_free_bytes, None);
    }

    #[test]
    fn playback_secret_is_created_once() {
        let store = MemStore::default();
        let first = playback_secret(&store).expect("create secret");
        assert_eq!(first.len(), 32);
        assert_eq!(playback_secret(&store).expect("read secret"), first);
    }

    #[test]
    fn burst_allowance_keeps_memory_free() {
        const GIB: u64 = 1 << 30;
        const MIB: u64 = 1 << 20;
        // Under 2 GiB of RAM: no burst at all.
        assert_eq!(burst_allowance_of(Some(GIB), Some(GIB / 2), 0), Some(0));
        // Half of what is available past 1 GiB.
        assert_eq!(
            burst_allowance_of(Some(8 * GIB), Some(3 * GIB), 0),
            Some(GIB)
        );
        assert_eq!(burst_allowance_of(Some(8 * GIB), Some(GIB / 2), 0), Some(0));
        assert_eq!(burst_allowance_of(None, Some(5 * GIB), 0), Some(2 * GIB));
        // Nothing says what is available: an eighth of the RAM.
        assert_eq!(burst_allowance_of(Some(16 * GIB), None, 0), Some(2 * GIB));
        assert_eq!(burst_allowance_of(None, None, 0), None);
        // The burst's own memory counts as available: taking it does not
        // shrink the allowance, and with all of it taken 1 GiB stays free.
        let free = GIB + 400 * MIB;
        let allowance = burst_allowance_of(Some(8 * GIB), Some(free), 0).unwrap();
        assert_eq!(allowance, 192 * MIB, "rounded down to 16 MiB");
        assert_eq!(
            burst_allowance_of(Some(8 * GIB), Some(free - allowance), allowance),
            Some(allowance)
        );
        assert!(free - allowance >= GIB);
        // Memory taken by something else shrinks it at once.
        assert_eq!(
            burst_allowance_of(Some(8 * GIB), Some(GIB - allowance), allowance),
            Some(0)
        );
        let (total, available) = memory();
        if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            assert!(total.is_some_and(|t| t > 0));
        }
        if cfg!(any(target_os = "macos", windows)) {
            assert!(available.is_some(), "what is available sizes the burst");
        }
        if let (Some(total), Some(available)) = (total, available) {
            assert!(available <= total);
        }
        // A container's cgroup limit bounds both.
        let (t, a) = (Some(16 * GIB), Some(8 * GIB));
        assert_eq!(within_cgroup(t, a, Some("max\n"), Some("1024\n")), (t, a));
        assert_eq!(within_cgroup(t, a, None, None), (t, a));
        let limit = format!("{}\n", 4 * GIB);
        let used = format!("{}\n", 3 * GIB);
        assert_eq!(
            within_cgroup(t, a, Some(&limit), Some(&used)),
            (Some(4 * GIB), Some(GIB))
        );
        assert_eq!(
            within_cgroup(None, None, Some(&limit), None),
            (Some(4 * GIB), None)
        );
        // A systemd service's own cgroup and its ancestors, innermost first.
        assert_eq!(
            cgroup_dirs(Some("0::/system.slice/seedpipe.service\n")),
            [
                "/sys/fs/cgroup/system.slice/seedpipe.service",
                "/sys/fs/cgroup/system.slice",
                "/sys/fs/cgroup",
            ]
        );
        assert_eq!(cgroup_dirs(Some("0::/\n")), ["/sys/fs/cgroup"]);
        assert_eq!(cgroup_dirs(Some("0::/../x\n")), ["/sys/fs/cgroup"]);
        assert_eq!(cgroup_dirs(None), ["/sys/fs/cgroup"]);
        assert_eq!(
            cgroup_dirs(Some("1:name=systemd:/a\n0::/a/b\n")),
            ["/sys/fs/cgroup/a/b", "/sys/fs/cgroup/a", "/sys/fs/cgroup"]
        );
    }

    #[test]
    fn mem_total_parses_meminfo() {
        let info = "MemTotal:        1953124 kB\nMemFree:          123 kB\n";
        assert_eq!(mem_total(info), Some(1_953_124 * 1024));
        assert_eq!(mem_total("MemFree: 1 kB\n"), None);
        assert_eq!(mem_total("MemTotal: lots kB\n"), None);
    }

    #[test]
    fn meminfo_fields_need_their_exact_key_and_unit() {
        let info = concat!(
            "MemTotal:        1953124 kB\n",
            "MemFree:          100000 kB\n",
            "MemAvailableX:        1 kB\n",
            "MemAvailable:     812345 kB\n",
            "HugePages_Total:       0\n",
        );
        assert_eq!(meminfo_bytes(info, "MemAvailable"), Some(812_345 * 1024));
        assert_eq!(meminfo_bytes(info, "MemTotal"), Some(1_953_124 * 1024));
        assert_eq!(meminfo_bytes(info, "HugePages_Total"), None, "no kB unit");
        assert_eq!(meminfo_bytes(info, "Cached"), None);
        assert_eq!(cache_limit_of(1_953_124 * 1024), 1_953_124 * 256);
        assert_eq!(cache_limit_of(64 << 20), 32 << 20);
    }

    #[test]
    fn status_parses_memory_and_threads() {
        let status = concat!(
            "Name:\tseedpipe\n",
            "VmPeak:\t  912340 kB\n",
            "VmSize:\t  901232 kB\n",
            "VmHWM:\t   183044 kB\n",
            "VmRSS:\t   150020 kB\n",
            "RssAnon:\t  120000 kB\n",
            "Threads:\t23\n",
            "SigQ:\t0/7468\n",
        );
        assert_eq!(
            parse_status(status),
            Status {
                rss: Some(150_020 * 1024),
                peak: Some(183_044 * 1024),
                vsize: Some(901_232 * 1024),
                threads: Some(23),
            }
        );
        // A kernel thread has no Vm* lines.
        assert_eq!(
            parse_status("Name:\tkthreadd\nThreads:\t1\n"),
            Status {
                threads: Some(1),
                ..Status::default()
            }
        );
    }

    #[test]
    fn stat_cpu_counts_fields_after_the_last_paren() {
        let stat = "4242 (my (odd) prog) S 1 4242 4242 0 -1 4194560 1200 0 3 0 250 50 0 0 20 0 7 0 12345 901232 37505 4294967295\n";
        assert_eq!(cpu_ticks(stat), Some(300));
        assert_eq!(cpu_ticks("1 (init) S 1 1 1"), None);
        assert_eq!(cpu_ticks("no parens at all"), None);
    }

    #[test]
    fn sample_reads_this_process() {
        mark_start();
        let sample = sample();
        assert!(sample.start_time_seconds.is_some_and(|t| t > 1.6e9));
        #[cfg(unix)]
        assert!(sample.open_fds.is_some_and(|n| n >= 3), "{sample:?}");
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            assert!(sample.memory_available_bytes.is_some());
            assert_eq!(sample.cache_limit_bytes, cache_limit());
        }
        #[cfg(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            windows
        ))]
        {
            assert!(
                sample.resident_memory_bytes.is_some_and(|n| n > 0),
                "{sample:?}"
            );
            assert!(
                sample.resident_memory_peak_bytes.is_some()
                    && sample.resident_memory_peak_bytes >= sample.resident_memory_bytes,
                "{sample:?}"
            );
            assert!(sample.cpu_seconds.is_some(), "{sample:?}");
            assert!(
                sample.memory_total_bytes > sample.resident_memory_bytes,
                "{sample:?}"
            );
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        assert_eq!(sample.cache_limit_bytes, None, "only the TV app applies it");
        assert_eq!(daemon_sample().cache_limit_bytes, None);
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
        {
            assert!(sample.threads.is_some_and(|n| n >= 1), "{sample:?}");
            assert!(
                sample.virtual_memory_bytes >= sample.resident_memory_bytes,
                "{sample:?}"
            );
        }
        #[cfg(windows)]
        {
            assert!(sample.open_fds.is_some_and(|n| n > 0), "{sample:?}");
            assert!(sample.memory_available_bytes.is_some(), "{sample:?}");
        }
    }

    #[test]
    fn time_conversions() {
        assert_eq!(timeval_secs(3, 250_000), 3.25);
        assert_eq!(filetime_secs(0, 25_000_000), 2.5);
        assert_eq!(filetime_secs(1, 0), 4_294_967_296.0 / 1e7);
    }

    #[test]
    fn fd_target_raises_toward_the_hard_limit_only() {
        assert_eq!(
            fd_target(Some(256), None),
            Some(FD_TARGET),
            "unlimited hard limit"
        );
        assert_eq!(fd_target(Some(1024), Some(4096)), Some(4096));
        assert_eq!(fd_target(Some(1024), Some(1 << 20)), Some(FD_TARGET));
        assert_eq!(
            fd_target(Some(1024), Some(1024)),
            None,
            "already at the hard limit"
        );
        assert_eq!(fd_target(Some(1 << 20), None), None, "never lowers");
        assert_eq!(fd_target(None, None), None, "unlimited soft limit");
    }

    #[cfg(unix)]
    #[test]
    fn raise_fd_limit_reaches_the_target_or_the_hard_limit() {
        let before = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        let after = raise_fd_limit();
        assert_eq!(after, fd_limit());
        let want = before.maximum.map_or(FD_TARGET, |hard| hard.min(FD_TARGET));
        if let Some(soft) = before.current {
            assert!(
                after.is_some_and(|now| now >= soft.max(want)),
                "{before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn peer_limit_never_raises() {
        assert!(peer_limit(7) <= 7);
        assert_eq!(peer_limit(0), 0);
    }
}
