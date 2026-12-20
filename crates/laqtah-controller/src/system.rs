//! Machine resources for the replay storage policy.
//!
//! The policy itself lives in `laqtah-contract`; this module only reads the two numbers it
//! needs. Disk figures describe the library root, never the configuration directory, because
//! that is where saved replays and a disk-backed replay ring live.

use laqtah_contract::MemoryInfo;
use std::path::Path;

/// Reads total/available RAM and the free space of the library folder.
///
/// A failed read yields zero for that figure. Zero free disk or RAM then fails the start with
/// the policy's precise message instead of silently pretending the resource exists.
pub fn memory_info(disk_root: &Path) -> MemoryInfo {
    let (total_mb, available_mb) = memory_megabytes();
    MemoryInfo {
        total_mb,
        available_mb,
        disk_free_mb: disk_free_megabytes(disk_root).unwrap_or(0),
        disk_replay_supported: laqtah_capabilities::disk_replay_supported(),
    }
}

const MIB: u64 = 1024 * 1024;

#[cfg(unix)]
fn memory_megabytes() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    parse_meminfo(&text)
}

/// Reads `MemTotal` and `MemAvailable` (or `MemFree` on very old kernels), in megabytes.
#[cfg(unix)]
fn parse_meminfo(text: &str) -> (u64, u64) {
    let mut total_kib = None;
    let mut available_kib = None;
    let mut free_kib = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("MemTotal:") {
            total_kib = kibibytes(value);
        } else if let Some(value) = line.strip_prefix("MemAvailable:") {
            available_kib = kibibytes(value);
        } else if let Some(value) = line.strip_prefix("MemFree:") {
            free_kib = kibibytes(value);
        }
    }
    let total = total_kib.unwrap_or(0);
    let available = available_kib.or(free_kib).unwrap_or(0);
    (total / 1024, available / 1024)
}

#[cfg(unix)]
fn kibibytes(value: &str) -> Option<u64> {
    value.split_whitespace().next()?.parse().ok()
}

#[cfg(unix)]
fn disk_free_megabytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `stat` is a valid writable statvfs buffer and `path` is a NUL-terminated string
    // that outlives the call. statvfs does not retain either pointer.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned success, so it initialized the buffer.
    let stat = unsafe { stat.assume_init() };
    let bytes = u128::from(stat.f_bavail).saturating_mul(u128::from(stat.f_frsize));
    Some((bytes / u128::from(MIB)) as u64)
}

#[cfg(windows)]
fn memory_megabytes() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return (0, 0);
    }
    (status.ullTotalPhys / MIB, status.ullAvailPhys / MIB)
}

#[cfg(windows)]
fn disk_free_megabytes(path: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let path = HSTRING::from(path.as_os_str());
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&path, Some(&mut free), None, None) }.ok()?;
    Some(free / MIB)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn meminfo_reads_total_and_available_in_megabytes() {
        let text = "\
MemTotal:       16316376 kB
MemFree:         1234567 kB
MemAvailable:    8034567 kB
Buffers:          100000 kB
";
        assert_eq!(parse_meminfo(text), (15_933, 7_846));
    }

    #[test]
    fn meminfo_falls_back_to_free_memory_and_tolerates_missing_lines() {
        assert_eq!(parse_meminfo("MemTotal: 8192 kB\nMemFree: 4096 kB\n"), (8, 4));
        assert_eq!(parse_meminfo(""), (0, 0));
    }

    #[cfg(unix)]
    #[test]
    fn disk_free_reports_a_positive_number_for_an_existing_folder() {
        let root = std::env::temp_dir();
        assert!(disk_free_megabytes(&root).is_some_and(|free| free > 0));
    }
}
