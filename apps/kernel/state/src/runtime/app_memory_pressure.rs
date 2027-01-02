// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Real host and cgroup memory-pressure detection for App residency management.
//!
//! Apps have no fixed count limit; the kernel only suspends LRU background Apps
//! (and, as a last resort, older non-foreground visible Apps) when real host or
//! cgroup available memory drops below the low-memory reserve.

#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU8, Ordering};

/// Host low-memory threshold: under pressure when available memory drops below
/// `max(15% of total, 512 MiB)` (clamped to 20% on very small hosts < 1 GiB).
#[cfg(any(target_os = "linux", target_os = "macos", test))]
const HOST_MIN_RESERVE_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
const SMALL_HOST_BYTES: u64 = 1024 * 1024 * 1024;
/// Cgroup v2 low-memory threshold: under pressure when headroom drops below
/// `max(20% of limit, 128 MiB)` (clamped to 20% for tight test/container limits).
#[cfg(any(target_os = "linux", test))]
const CGROUP_MIN_RESERVE_BYTES: u64 = 128 * 1024 * 1024;

#[cfg(any(test, feature = "test-support"))]
const TEST_OVERRIDE_NONE: u8 = 0;
#[cfg(any(test, feature = "test-support"))]
const TEST_OVERRIDE_NORMAL: u8 = 1;
#[cfg(any(test, feature = "test-support"))]
const TEST_OVERRIDE_PRESSURE: u8 = 2;

#[cfg(any(test, feature = "test-support"))]
static TEST_PRESSURE_OVERRIDE: AtomicU8 = AtomicU8::new(TEST_OVERRIDE_NONE);

/// Scoped test override for deterministic memory-pressure unit tests.
#[cfg(any(test, feature = "test-support"))]
pub struct TestMemoryPressureGuard(u8);

#[cfg(any(test, feature = "test-support"))]
impl TestMemoryPressureGuard {
    pub fn set(under_pressure: bool) -> Self {
        let next = if under_pressure {
            TEST_OVERRIDE_PRESSURE
        } else {
            TEST_OVERRIDE_NORMAL
        };
        let prev = TEST_PRESSURE_OVERRIDE.swap(next, Ordering::AcqRel);
        Self(prev)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for TestMemoryPressureGuard {
    fn drop(&mut self) {
        TEST_PRESSURE_OVERRIDE.store(self.0, Ordering::Release);
    }
}

/// Returns `true` only when the machine or container cgroup is under real
/// low-memory pressure. Fail-open (returns `false`) if memory stats cannot be
/// read so Apps are never spuriously blocked on an unreadable stat file.
pub fn is_under_memory_pressure() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    match TEST_PRESSURE_OVERRIDE.load(Ordering::Acquire) {
        TEST_OVERRIDE_NORMAL => return false,
        TEST_OVERRIDE_PRESSURE => return true,
        _ => {}
    }
    platform_under_memory_pressure()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn host_under_pressure(total_bytes: u64, available_bytes: u64) -> bool {
    if total_bytes == 0 {
        return false;
    }
    let reserve = if total_bytes < SMALL_HOST_BYTES {
        total_bytes / 5
    } else {
        (total_bytes * 15 / 100).max(HOST_MIN_RESERVE_BYTES)
    };
    available_bytes < reserve
}

#[cfg(any(target_os = "linux", test))]
fn cgroup_under_pressure(limit_bytes: u64, current_bytes: u64) -> bool {
    if limit_bytes == 0 {
        return false;
    }
    let headroom = limit_bytes.saturating_sub(current_bytes);
    let twenty_pct = limit_bytes / 5;
    let reserve = if limit_bytes < CGROUP_MIN_RESERVE_BYTES * 5 {
        twenty_pct
    } else {
        twenty_pct.max(CGROUP_MIN_RESERVE_BYTES)
    };
    headroom < reserve
}

#[cfg(any(target_os = "linux", test))]
fn any_cgroup_ancestor_under_pressure(ancestors: &[(u64, u64)]) -> bool {
    ancestors
        .iter()
        .any(|&(limit, current)| cgroup_under_pressure(limit, current))
}

#[cfg(target_os = "linux")]
fn platform_under_memory_pressure() -> bool {
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        if let Some((total, available)) = parse_linux_meminfo(&meminfo) {
            if host_under_pressure(total, available) {
                return true;
            }
        }
    }
    if any_cgroup_ancestor_under_pressure(&read_linux_cgroup_v2_ancestors()) {
        return true;
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_meminfo(contents: &str) -> Option<(u64, u64)> {
    let read_kib = |key: &str| -> Option<u64> {
        let line = contents.lines().find(|line| {
            line.split_once(':')
                .is_some_and(|(name, _)| name.trim() == key)
        })?;
        let (_, value) = line.split_once(':')?;
        let kib = value.split_whitespace().next()?.parse::<u64>().ok()?;
        kib.checked_mul(1024)
    };
    Some((read_kib("MemTotal")?, read_kib("MemAvailable")?))
}

#[cfg(target_os = "linux")]
fn read_linux_cgroup_v2_ancestors() -> Vec<(u64, u64)> {
    let Ok(cgroup) = std::fs::read_to_string("/proc/self/cgroup") else {
        return Vec::new();
    };
    read_linux_cgroup_v2_ancestors_in(std::path::Path::new("/sys/fs/cgroup"), &cgroup)
}

#[cfg(any(target_os = "linux", test))]
fn read_linux_cgroup_v2_ancestors_in(
    mount: &std::path::Path,
    cgroup_contents: &str,
) -> Vec<(u64, u64)> {
    let Some(rel) = parse_cgroup_v2_path(cgroup_contents) else {
        return Vec::new();
    };
    let mut dir = mount.to_path_buf();
    let trimmed = rel.trim_start_matches('/');
    if !trimmed.is_empty() {
        dir.push(trimmed);
    }
    // Evaluate every constrained ancestor along the hierarchy so pressure in a
    // shared parent cgroup (from siblings) is never masked by a healthy child.
    let mut ancestors = Vec::new();
    let mut cur = dir.as_path();
    loop {
        if let Ok(raw_max) = std::fs::read_to_string(cur.join("memory.max")) {
            if let Ok(limit) = raw_max.trim().parse::<u64>() {
                if let Ok(raw_cur) = std::fs::read_to_string(cur.join("memory.current")) {
                    if let Ok(current) = raw_cur.trim().parse::<u64>() {
                        let reclaimable = std::fs::read_to_string(cur.join("memory.stat"))
                            .ok()
                            .and_then(|stat| parse_inactive_file(&stat))
                            .unwrap_or(0);
                        ancestors.push((limit, current.saturating_sub(reclaimable)));
                    }
                }
            }
        }
        if cur == mount {
            break;
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    ancestors
}

#[cfg(any(target_os = "linux", test))]
fn parse_inactive_file(stat: &str) -> Option<u64> {
    stat.lines().find_map(|line| {
        line.strip_prefix("inactive_file")?
            .strip_prefix(' ')?
            .trim()
            .parse::<u64>()
            .ok()
    })
}

#[cfg(any(target_os = "linux", test))]
fn parse_cgroup_v2_path(contents: &str) -> Option<&str> {
    contents
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
}

#[cfg(target_os = "macos")]
fn platform_under_memory_pressure() -> bool {
    let Some((total, available)) = read_macos_memory() else {
        return false;
    };
    host_under_pressure(total, available)
}

#[cfg(target_os = "macos")]
fn read_macos_memory() -> Option<(u64, u64)> {
    let mut total: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let name = std::ffi::CString::new("hw.memsize").ok()?;
    let ok = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut total as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok != 0 || total == 0 {
        return None;
    }
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return None;
    }
    let mut vm_stat = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = (std::mem::size_of::<libc::vm_statistics64>()
        / std::mem::size_of::<libc::natural_t>())
        as libc::mach_msg_type_number_t;
    // libc deprecates its binding in favor of mach2; the OS API remains supported.
    #[allow(deprecated)]
    let host = unsafe { libc::mach_host_self() };
    let kr = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            vm_stat.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if kr != libc::KERN_SUCCESS {
        return None;
    }
    let stat = unsafe { vm_stat.assume_init() };
    let free_pages = u64::from(stat.free_count)
        .saturating_add(u64::from(stat.inactive_count))
        .saturating_add(u64::from(stat.purgeable_count));
    let available = free_pages.saturating_mul(page_size as u64);
    Some((total, available))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_under_memory_pressure() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_cgroup_pressure_thresholds_trigger_only_under_real_low_memory() {
        let gib = 1024 * 1024 * 1024_u64;
        let mib = 1024 * 1024_u64;
        // 8 GiB phone/laptop: 15% = 1.2 GiB reserve.
        assert!(!host_under_pressure(8 * gib, 2 * gib));
        assert!(host_under_pressure(8 * gib, 900 * mib));
        // 2 GiB machine: 15% = 307 MiB -> floor 512 MiB.
        assert!(!host_under_pressure(2 * gib, 600 * mib));
        assert!(host_under_pressure(2 * gib, 400 * mib));
        // Cgroup 500 MiB limit: 20% = 100 MiB headroom threshold.
        assert!(!cgroup_under_pressure(500 * mib, 350 * mib));
        assert!(cgroup_under_pressure(500 * mib, 420 * mib));
        // Cgroup 2 GiB limit: 20% = 409 MiB headroom threshold.
        assert!(!cgroup_under_pressure(2 * gib, gib));
        assert!(cgroup_under_pressure(2 * gib, 1800 * mib));
        // Nested cgroups: a healthy 1 GiB child inside a 4 GiB parent at 3.9 GiB
        // (sibling usage) must report pressure from the constrained ancestor.
        assert!(any_cgroup_ancestor_under_pressure(&[
            (gib, 100 * mib),
            (4 * gib, 3900 * mib),
        ]));
        assert!(!any_cgroup_ancestor_under_pressure(&[
            (gib, 100 * mib),
            (4 * gib, gib),
        ]));
    }

    #[test]
    fn file_cache_only_cgroup_pressure_is_not_real_shortage() {
        let mib = 1024 * 1024_u64;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let child = root.join("child");
        std::fs::create_dir(&child).unwrap();
        let write_level = |dir: &std::path::Path, max: u64, current: u64, inactive: u64| {
            std::fs::write(dir.join("memory.max"), format!("{max}\n")).unwrap();
            std::fs::write(dir.join("memory.current"), format!("{current}\n")).unwrap();
            std::fs::write(
                dir.join("memory.stat"),
                format!("anon 1\ninactive_file {inactive}\n"),
            )
            .unwrap();
        };
        write_level(root, 1000 * mib, 950 * mib, 600 * mib);
        write_level(&child, 500 * mib, 460 * mib, 300 * mib);
        assert!(!any_cgroup_ancestor_under_pressure(
            &read_linux_cgroup_v2_ancestors_in(root, "0::/child\n")
        ));

        // Reclaimable inactive_file larger than memory.current saturates at 0.
        std::fs::write(
            child.join("memory.stat"),
            format!("inactive_file {}\n", 500 * mib),
        )
        .unwrap();
        assert_eq!(
            read_linux_cgroup_v2_ancestors_in(root, "0::/child\n"),
            vec![(500 * mib, 0), (1000 * mib, 350 * mib)]
        );
        assert!(!any_cgroup_ancestor_under_pressure(
            &read_linux_cgroup_v2_ancestors_in(root, "0::/child\n")
        ));
    }

    #[test]
    fn real_cgroup_shortage_with_low_file_cache_is_pressure() {
        let mib = 1024 * 1024_u64;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let child = root.join("child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(root.join("memory.max"), format!("{}\n", 1000 * mib)).unwrap();
        std::fs::write(root.join("memory.current"), format!("{}\n", 950 * mib)).unwrap();
        std::fs::write(
            root.join("memory.stat"),
            format!("inactive_file {}\n", 50 * mib),
        )
        .unwrap();
        std::fs::write(child.join("memory.max"), format!("{}\n", 500 * mib)).unwrap();
        std::fs::write(child.join("memory.current"), format!("{}\n", 100 * mib)).unwrap();
        std::fs::write(child.join("memory.stat"), "inactive_file 0\n").unwrap();
        assert!(any_cgroup_ancestor_under_pressure(
            &read_linux_cgroup_v2_ancestors_in(root, "0::/child\n")
        ));
    }

    #[test]
    fn parses_linux_meminfo_and_cgroup_v2_path() {
        let meminfo =
            "MemTotal:       8192000 kB\nMemFree:         512000 kB\nMemAvailable:   2048000 kB\n";
        assert_eq!(
            parse_linux_meminfo(meminfo),
            Some((8192000 * 1024, 2048000 * 1024))
        );
        assert_eq!(
            parse_cgroup_v2_path("0::/system.slice/p2l191-test.service\n"),
            Some("/system.slice/p2l191-test.service")
        );
    }
}
