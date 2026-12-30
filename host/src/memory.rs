//! Process and system memory samples for the host log and allocation failures.
//!
//! The Desktop runs for days, and an `allocation failed` abort used to leave no
//! record of how much memory the process or the machine had left. A sample is
//! written once at startup and every minute after, and the same sample is
//! appended to the `crash.log` allocation record. Every query here is
//! allocation-free, so the crash record stays usable after the allocator has
//! returned null.

use std::sync::Once;
use std::time::Duration;

/// How often the host log records a process memory sample.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(60);

/// A point-in-time view of this process's memory use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Resident set size (working set) in bytes.
    pub rss_bytes: u64,
    /// Peak resident set size in bytes.
    pub peak_rss_bytes: u64,
    /// Virtual address space size, when the platform reports it.
    pub virtual_bytes: Option<u64>,
    /// Commit charge, when the platform reports it (Windows `PagefileUsage`).
    pub commit_bytes: Option<u64>,
    /// Private commit, when the platform reports it (Windows `PrivateUsage`).
    pub private_bytes: Option<u64>,
    /// Kernel handle count (Windows).
    pub handle_count: Option<u64>,
    /// Thread count, when the platform reports it.
    pub thread_count: Option<u64>,
}

/// A point-in-time view of the machine's physical and commit memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    /// System commit limit (RAM + page file), when the platform reports it.
    pub commit_limit_bytes: Option<u64>,
    /// System commit still available before the limit is hit.
    pub commit_available_bytes: Option<u64>,
    pub under_pressure: bool,
}

/// One process and system sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub process: ProcessMemory,
    pub system: Option<SystemMemory>,
}

/// Take a sample of this process and the machine. Allocation-free.
pub fn snapshot() -> MemorySnapshot {
    MemorySnapshot {
        process: platform_process(),
        system: platform_system(),
    }
}

fn under_pressure(total_bytes: u64, available_bytes: u64) -> bool {
    total_bytes > 0
        && available_bytes.saturating_mul(100)
            <= total_bytes.saturating_mul(crate::apps::memory::PRESSURE_AVAILABLE_RATIO_PERCENT)
}

/// Log a startup sample and start the periodic sampler once per process.
pub fn start_observation() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        log_sample("startup", 0);
        let spawned = std::thread::Builder::new()
            .name("memory-sample".into())
            .spawn(|| {
                let start = std::time::Instant::now();
                loop {
                    std::thread::sleep(SAMPLE_INTERVAL);
                    log_sample("periodic", start.elapsed().as_secs());
                }
            });
        if spawned.is_err() {
            tracing::warn!(
                event = "process_memory_sample_unavailable",
                "process memory sampler thread could not start"
            );
        }
    });
}

fn log_sample(phase: &str, uptime_s: u64) {
    let sample = snapshot();
    let process = sample.process;
    let system = sample.system;
    tracing::info!(
        event = "process_memory",
        phase,
        uptime_s,
        rss_bytes = process.rss_bytes,
        peak_rss_bytes = process.peak_rss_bytes,
        virtual_bytes = process.virtual_bytes,
        commit_bytes = process.commit_bytes,
        private_bytes = process.private_bytes,
        handles = process.handle_count,
        threads = process.thread_count,
        system_total_bytes = system.map(|system| system.total_bytes),
        system_available_bytes = system.map(|system| system.available_bytes),
        system_commit_limit_bytes = system.and_then(|system| system.commit_limit_bytes),
        system_commit_available_bytes = system.and_then(|system| system.commit_available_bytes),
        system_under_pressure = system.map(|system| system.under_pressure),
        "process memory sample"
    );
}

/// Parse the `Vm*`/`Threads` fields of Linux `/proc/self/status`.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_status(raw: &str) -> ProcessMemory {
    let mut memory = ProcessMemory::default();
    for line in raw.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let first = rest.split_whitespace().next();
        match key.trim() {
            "VmSize" => {
                memory.virtual_bytes = first
                    .and_then(|value| value.parse::<u64>().ok())
                    .map(|kb| kb.saturating_mul(1024));
            }
            "VmRSS" => {
                if let Some(kb) = first.and_then(|value| value.parse::<u64>().ok()) {
                    memory.rss_bytes = kb.saturating_mul(1024);
                }
            }
            "VmHWM" => {
                if let Some(kb) = first.and_then(|value| value.parse::<u64>().ok()) {
                    memory.peak_rss_bytes = kb.saturating_mul(1024);
                }
            }
            "Threads" => {
                memory.thread_count = first.and_then(|value| value.parse::<u64>().ok());
            }
            _ => {}
        }
    }
    memory
}

/// Parse Linux `/proc/meminfo`, including commit headroom when it is present.
#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(raw: &str) -> Option<SystemMemory> {
    let mut total_kb = None;
    let mut available_kb = None;
    let mut commit_limit_kb = None;
    let mut committed_kb = None;
    for line in raw.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok());
        match key.trim() {
            "MemTotal" => total_kb = value,
            "MemAvailable" => available_kb = value,
            "CommitLimit" => commit_limit_kb = value,
            "Committed_AS" => committed_kb = value,
            _ => {}
        }
    }
    let total = total_kb?.saturating_mul(1024);
    let available = available_kb?.saturating_mul(1024).min(total);
    if total == 0 {
        return None;
    }
    let commit_limit_bytes = commit_limit_kb.map(|kb| kb.saturating_mul(1024));
    let commit_available_bytes = match (commit_limit_bytes, committed_kb) {
        (Some(limit), Some(committed)) => {
            Some(limit.saturating_sub(committed.saturating_mul(1024)))
        }
        _ => None,
    };
    Some(SystemMemory {
        total_bytes: total,
        available_bytes: available,
        commit_limit_bytes,
        commit_available_bytes,
        under_pressure: under_pressure(total, available),
    })
}

/// Read a fixed proc file through libc into a stack buffer, without allocating.
#[cfg(target_os = "linux")]
fn with_static_file<R>(path: &'static [u8], parse: impl FnOnce(&str) -> R) -> Option<R> {
    // SAFETY: `path` is a live NUL-terminated byte string for the call.
    let fd = unsafe { libc::open(path.as_ptr().cast(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut buf = [0u8; 8192];
    let mut len = 0usize;
    while len < buf.len() {
        // SAFETY: the destination is in bounds of `buf` and the descriptor is open.
        let read = unsafe { libc::read(fd, buf[len..].as_mut_ptr().cast(), buf.len() - len) };
        if read <= 0 {
            break;
        }
        len += read as usize;
    }
    // SAFETY: `fd` was opened above and is not used after this close.
    unsafe { libc::close(fd) };
    let text = std::str::from_utf8(&buf[..len]).ok()?;
    Some(parse(text))
}

#[cfg(target_os = "linux")]
fn platform_process() -> ProcessMemory {
    with_static_file(b"/proc/self/status\0", parse_proc_status).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn platform_system() -> Option<SystemMemory> {
    with_static_file(b"/proc/meminfo\0", parse_meminfo).flatten()
}

#[cfg(target_os = "macos")]
fn platform_process() -> ProcessMemory {
    let mut info: libc::mach_task_basic_info = unsafe { std::mem::zeroed() };
    let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
    #[allow(deprecated)]
    let task = unsafe { libc::mach_task_self() };
    // SAFETY: `info` is the documented result buffer for MACH_TASK_BASIC_INFO,
    // and `count` gives its size in natural_t words.
    let rc = unsafe {
        libc::task_info(
            task,
            libc::MACH_TASK_BASIC_INFO,
            (&mut info as *mut libc::mach_task_basic_info).cast(),
            &mut count,
        )
    };
    if rc != libc::KERN_SUCCESS {
        return ProcessMemory::default();
    }
    ProcessMemory {
        rss_bytes: info.resident_size as u64,
        peak_rss_bytes: info.resident_size_max as u64,
        virtual_bytes: Some(info.virtual_size as u64),
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
fn platform_system() -> Option<SystemMemory> {
    let status = crate::apps::memory::status()?;
    Some(SystemMemory {
        total_bytes: status.total_bytes,
        available_bytes: status.available_bytes,
        commit_limit_bytes: None,
        commit_available_bytes: None,
        under_pressure: under_pressure(status.total_bytes, status.available_bytes),
    })
}

#[cfg(windows)]
fn platform_process() -> ProcessMemory {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetProcessHandleCount,
    };

    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: the process handle is the current-process pseudo handle, and
    // `counters` is sized for PROCESS_MEMORY_COUNTERS_EX with its `cb` set.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if ok == 0 {
        return ProcessMemory::default();
    }
    let mut handles = 0u32;
    // SAFETY: the out-pointer is valid and the handle is the current process.
    let handle_count = (unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut handles) } != 0)
        .then_some(handles as u64);
    let thread_count = {
        // SAFETY: the returned snapshot handle is closed below; each entry is
        // initialized by Thread32First/Thread32Next on success.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            None
        } else {
            let pid = unsafe { GetCurrentProcessId() };
            let mut entry = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut count = 0u64;
            let mut ok = unsafe { Thread32First(snapshot, &mut entry) };
            while ok != 0 {
                if entry.th32OwnerProcessID == pid {
                    count += 1;
                }
                entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
                ok = unsafe { Thread32Next(snapshot, &mut entry) };
            }
            unsafe { CloseHandle(snapshot) };
            Some(count)
        }
    };
    ProcessMemory {
        rss_bytes: counters.WorkingSetSize as u64,
        peak_rss_bytes: counters.PeakWorkingSetSize as u64,
        virtual_bytes: None,
        commit_bytes: Some(counters.PagefileUsage as u64),
        private_bytes: Some(counters.PrivateUsage as u64),
        handle_count,
        thread_count,
    }
}

#[cfg(windows)]
fn platform_system() -> Option<SystemMemory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a valid, correctly-sized MEMORYSTATUSEX.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ullTotalPhys == 0 {
        return None;
    }
    Some(SystemMemory {
        total_bytes: status.ullTotalPhys,
        available_bytes: status.ullAvailPhys.min(status.ullTotalPhys),
        commit_limit_bytes: Some(status.ullTotalPageFile),
        commit_available_bytes: Some(status.ullAvailPageFile),
        under_pressure: under_pressure(status.ullTotalPhys, status.ullAvailPhys),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform_process() -> ProcessMemory {
    ProcessMemory::default()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform_system() -> Option<SystemMemory> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_status_reports_rss_peak_virtual_and_threads() {
        let raw = "Name:\tfutureos\n\
                   VmSize:\t  123456 kB\n\
                   VmRSS:\t   20480 kB\n\
                   VmHWM:\t   30000 kB\n\
                   Threads:\t42\n";
        let memory = parse_proc_status(raw);
        assert_eq!(memory.rss_bytes, 20_480 * 1024);
        assert_eq!(memory.peak_rss_bytes, 30_000 * 1024);
        assert_eq!(memory.virtual_bytes, Some(123_456 * 1024));
        assert_eq!(memory.thread_count, Some(42));
        assert_eq!(memory.handle_count, None);
    }

    #[test]
    fn meminfo_reports_physical_and_commit_headroom() {
        let raw = "MemTotal:       16000000 kB\n\
                   MemAvailable:    8000000 kB\n\
                   CommitLimit:    20000000 kB\n\
                   Committed_AS:   12000000 kB\n";
        let system = parse_meminfo(raw).expect("meminfo parses");
        assert_eq!(system.total_bytes, 16_000_000 * 1024);
        assert_eq!(system.available_bytes, 8_000_000 * 1024);
        assert_eq!(system.commit_limit_bytes, Some(20_000_000 * 1024));
        assert_eq!(system.commit_available_bytes, Some(8_000_000 * 1024));
        assert!(!system.under_pressure);

        let pressured = parse_meminfo(
            "MemTotal: 16000000 kB\nMemAvailable: 800000 kB\nCommitLimit: 16000000 kB\nCommitted_AS: 15900000 kB\n",
        )
        .expect("meminfo parses");
        assert!(pressured.under_pressure);
        assert_eq!(pressured.commit_available_bytes, Some(100_000 * 1024));
    }

    #[test]
    fn meminfo_without_commit_fields_or_total_is_handled() {
        assert!(parse_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n").is_none());
        assert!(parse_meminfo("MemAvailable: 100 kB\n").is_none());
        let system = parse_meminfo("MemTotal: 100 kB\nMemAvailable: 50 kB\n").unwrap();
        assert_eq!(system.commit_limit_bytes, None);
        assert_eq!(system.commit_available_bytes, None);
    }

    #[test]
    fn current_platform_reports_its_own_process_memory() {
        let sample = snapshot();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            assert!(
                sample.process.rss_bytes > 0,
                "the process must report its own RSS: {:?}",
                sample.process
            );
            assert!(
                sample.process.peak_rss_bytes >= sample.process.rss_bytes,
                "peak RSS cannot be below current RSS: {:?}",
                sample.process
            );
            assert!(sample.system.is_some(), "system memory must be readable");
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let _ = sample;
    }
}
