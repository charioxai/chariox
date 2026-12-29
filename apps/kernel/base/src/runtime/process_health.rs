use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelProcessHealthSnapshot {
    pub process_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_resident_set_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_resident_set_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<crate::runtime::cpu_attribution::KernelCpuAttributionSnapshot>,
}

impl KernelProcessHealthSnapshot {
    pub fn current() -> Self {
        Self {
            process_id: std::process::id(),
            current_resident_set_bytes: resident_set_bytes_for_pid(std::process::id()),
            peak_resident_set_bytes: peak_resident_set_bytes(),
            cpu: Some(crate::runtime::cpu_attribution::snapshot()),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn resident_set_bytes_for_pid(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let result = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if result != size {
        return None;
    }
    let resident = unsafe { info.assume_init() }.pti_resident_size;
    (resident > 0).then_some(resident)
}

#[cfg(target_os = "linux")]
pub fn resident_set_bytes_for_pid(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let resident_pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if resident_pages == 0 || page_size <= 0 {
        return None;
    }
    resident_pages.checked_mul(u64::try_from(page_size).ok()?)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub fn resident_set_bytes_for_pid(_pid: u32) -> Option<u64> {
    None
}

#[cfg(unix)]
pub fn signal_pid(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|pid| *pid > 1)
}

#[cfg(unix)]
pub fn process_running(pid: u32) -> bool {
    let Some(pid) = signal_pid(pid) else {
        return false;
    };
    let result = unsafe { libc::kill(pid, 0) };
    result == 0
}

#[cfg(not(unix))]
pub fn process_running(pid: u32) -> bool {
    resident_set_bytes_for_pid(pid).is_some()
}

/// True only when the OS confirms `pid` no longer exists (`ESRCH`). `EPERM` means the process is
/// still running under another credential, and invalid PIDs or other errors stay unconfirmed.
#[cfg(unix)]
pub fn process_confirmed_exited(pid: u32) -> bool {
    let Some(pid) = signal_pid(pid) else {
        return false;
    };
    let result = unsafe { libc::kill(pid, 0) };
    if result == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
pub fn process_confirmed_exited(_pid: u32) -> bool {
    false
}

/// Ends `pid`, a child of this kernel its caller has not reaped, with all it
/// started: its run on Linux, its run's process group on macOS (where `pid`
/// leads it). Whether its run was ended.
#[cfg(target_os = "linux")]
pub fn terminate_process_tree(pid: u32) -> bool {
    let Some(target) = signal_pid(pid) else {
        return false;
    };
    match super::process_resources::Run::of_process(pid) {
        Some(run) => run.end(),
        None => {
            // SAFETY: the caller's own unreaped child, never 0, 1 or a group.
            unsafe { libc::kill(target, libc::SIGKILL) };
            false
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn terminate_process_tree(pid: u32) -> bool {
    let Some(target) = signal_pid(pid) else {
        return false;
    };
    // SAFETY: the caller's own unreaped child; its group only where it leads it.
    unsafe {
        if libc::getpgid(target) == target {
            libc::kill(-target, libc::SIGKILL) == 0
        } else {
            libc::kill(target, libc::SIGKILL);
            false
        }
    }
}

#[cfg(not(unix))]
pub fn terminate_process_tree(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn peak_resident_set_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let result = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    let max_rss = u64::try_from(usage.ru_maxrss).ok()?;
    if max_rss == 0 {
        return None;
    }
    Some(rusage_maxrss_to_bytes(max_rss))
}

#[cfg(not(unix))]
fn peak_resident_set_bytes() -> Option<u64> {
    None
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn rusage_maxrss_to_bytes(max_rss: u64) -> u64 {
    max_rss
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
fn rusage_maxrss_to_bytes(max_rss: u64) -> u64 {
    max_rss.saturating_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::process_confirmed_exited;

    #[test]
    fn row2882_process_confirmed_exited_rejects_live_and_invalid_pids() {
        assert!(!process_confirmed_exited(std::process::id()));
        assert!(!process_confirmed_exited(0));
        assert!(!process_confirmed_exited(1));
        assert!(!process_confirmed_exited(u32::MAX));
    }
}
