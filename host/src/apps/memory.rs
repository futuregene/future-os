//! Host memory pressure for the desktop's kept-alive app frames.
//!
//! The renderer can see its own `performance.memory` hint, but WebKit does not
//! expose it and that hint cannot see pressure elsewhere on the machine. This
//! asks the operating system for total/available physical memory so the app
//! lifecycle can shrink its warm pool before the machine starts swapping.

use serde::Serialize;

/// Available memory below this share of physical memory counts as pressure.
pub const PRESSURE_AVAILABLE_RATIO_PERCENT: u64 = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStatus {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub under_pressure: bool,
}

impl MemoryStatus {
    fn from_amounts(total_bytes: u64, available_bytes: u64) -> Self {
        let available_bytes = available_bytes.min(total_bytes);
        let under_pressure = total_bytes > 0
            && available_bytes.saturating_mul(100)
                <= total_bytes.saturating_mul(PRESSURE_AVAILABLE_RATIO_PERCENT);
        Self {
            total_bytes,
            available_bytes,
            under_pressure,
        }
    }
}

/// Current physical memory status, or `None` when this platform cannot report it.
pub fn status() -> Option<MemoryStatus> {
    platform_status()
}

/// Parse Linux `/proc/meminfo`. `MemAvailable` accounts for reclaimable cache,
/// unlike raw `MemFree`; values are reported in kB.
#[cfg(any(target_os = "linux", test))]
fn parse_linux_meminfo(raw: &str) -> Option<MemoryStatus> {
    let mut total_kb = None;
    let mut available_kb = None;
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
            _ => {}
        }
    }
    let total = total_kb?.saturating_mul(1024);
    let available = available_kb?.saturating_mul(1024);
    (total > 0).then(|| MemoryStatus::from_amounts(total, available))
}

#[cfg(target_os = "linux")]
fn platform_status() -> Option<MemoryStatus> {
    let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_linux_meminfo(&raw)
}

#[cfg(target_os = "macos")]
fn platform_status() -> Option<MemoryStatus> {
    use std::ffi::c_void;

    // SAFETY: sysctlbyname writes a u64 into `total` and updates its size;
    // host_statistics64 writes the documented vm_statistics64 structure. Both
    // pointers are valid for the duration of each call.
    unsafe {
        let mut total: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let name = b"hw.memsize\0";
        let rc = libc::sysctlbyname(
            name.as_ptr().cast(),
            (&mut total as *mut u64).cast::<c_void>(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if rc != 0 || total == 0 {
            return None;
        }

        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        let rc = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut count,
        );
        if rc != libc::KERN_SUCCESS {
            return None;
        }
        let page_size = libc::sysconf(libc::_SC_PAGESIZE);
        if page_size <= 0 {
            return None;
        }
        // Match the system-monitor app: inactive and speculative pages are
        // reclaimable cache, while "free" alone makes every Mac look full.
        let pages = u64::from(stats.free_count)
            .saturating_add(u64::from(stats.inactive_count))
            .saturating_add(u64::from(stats.speculative_count));
        let available = pages.saturating_mul(page_size as u64);
        Some(MemoryStatus::from_amounts(total, available))
    }
}

#[cfg(windows)]
fn platform_status() -> Option<MemoryStatus> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a valid, correctly-sized MEMORYSTATUSEX.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    (status.ullTotalPhys > 0)
        .then(|| MemoryStatus::from_amounts(status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform_status() -> Option<MemoryStatus> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_meminfo_uses_mem_available_and_flags_scarce_memory() {
        let low = parse_linux_meminfo(
            "MemTotal:       16000000 kB\nMemFree:          500000 kB\nMemAvailable:     800000 kB\n",
        )
        .expect("meminfo parses");
        assert_eq!(low.total_bytes, 16_000_000 * 1024);
        assert_eq!(low.available_bytes, 800_000 * 1024);
        assert!(low.under_pressure, "5% available is pressure");

        let comfortable = parse_linux_meminfo(
            "MemTotal:       16000000 kB\nMemFree:         2000000 kB\nMemAvailable:    8000000 kB\n",
        )
        .expect("meminfo parses");
        assert!(!comfortable.under_pressure, "50% available is not pressure");
    }

    #[test]
    fn linux_meminfo_rejects_incomplete_or_zero_totals() {
        assert!(parse_linux_meminfo("MemTotal: 16000000 kB\n").is_none());
        assert!(parse_linux_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n").is_none());
    }

    #[test]
    fn pressure_threshold_is_eight_percent_inclusive_boundary() {
        // 8% available is the boundary (8 * 100 == 100 * 8) and counts as pressure.
        assert!(MemoryStatus::from_amounts(100, 8).under_pressure);
        assert!(!MemoryStatus::from_amounts(100, 9).under_pressure);
        // Available is clamped to total so a platform quirk cannot look like negative use.
        let clamped = MemoryStatus::from_amounts(100, 200);
        assert_eq!(clamped.available_bytes, 100);
    }

    #[test]
    fn current_platform_reports_plausible_memory_when_available() {
        if let Some(status) = status() {
            assert!(status.total_bytes > 0);
            assert!(status.available_bytes <= status.total_bytes);
        }
    }
}
