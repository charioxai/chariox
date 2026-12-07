//! RSS / physical-footprint watchdog for the contained Node.js child.
//! Enforces the process memory ceiling on macOS (where no cgroup exists) and
//! supplements Linux cgroup v2 when cgroups are not delegated.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct MemoryWatchdog {
    stop: Arc<AtomicBool>,
    oom_killed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MemoryWatchdog {
    pub fn start(pid: libc::pid_t, limit_bytes: u64, interval: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let oom_killed = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let oom_flag = oom_killed.clone();
        let handle = thread::Builder::new()
            .name("chariox-node-rss-watchdog".into())
            .spawn(move || {
                while !stop_flag.load(Ordering::Acquire) {
                    if let Some(bytes) = process_memory_bytes(pid) {
                        if bytes > limit_bytes {
                            oom_flag.store(true, Ordering::Release);
                            if pid > 1 {
                                unsafe {
                                    libc::kill(pid, libc::SIGKILL);
                                }
                            }
                            break;
                        }
                    }
                    thread::sleep(interval);
                }
            })
            .ok();
        Self {
            stop,
            oom_killed,
            thread: handle,
        }
    }

    pub fn triggered(&self) -> bool {
        self.oom_killed.load(Ordering::Acquire)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MemoryWatchdog {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "linux")]
pub fn process_memory_bytes(pid: libc::pid_t) -> Option<u64> {
    if pid <= 1 {
        return None;
    }
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return None;
    }
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let resident_pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    resident_pages.checked_mul(page_size as u64)
}

#[cfg(target_os = "macos")]
pub fn process_memory_bytes(pid: libc::pid_t) -> Option<u64> {
    if pid <= 1 {
        return None;
    }
    let mut rusage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let phys = if unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            rusage.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    } == 0
    {
        unsafe { rusage.assume_init() }.ri_phys_footprint
    } else {
        0
    };
    let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let resident = if unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        )
    } == size
    {
        unsafe { task.assume_init() }.pti_resident_size
    } else {
        0
    };
    let max_bytes = phys.max(resident);
    (max_bytes > 0).then_some(max_bytes)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_memory_bytes(_pid: libc::pid_t) -> Option<u64> {
    None
}
