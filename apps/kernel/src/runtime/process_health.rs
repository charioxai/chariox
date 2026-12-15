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
    pub(crate) fn current() -> Self {
        Self {
            process_id: std::process::id(),
            current_resident_set_bytes: resident_set_bytes_for_pid(std::process::id()),
            peak_resident_set_bytes: peak_resident_set_bytes(),
            cpu: Some(crate::runtime::cpu_attribution::snapshot()),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn resident_set_bytes_for_pid(pid: u32) -> Option<u64> {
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
pub(crate) fn resident_set_bytes_for_pid(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let resident_pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if resident_pages == 0 || page_size <= 0 {
        return None;
    }
    resident_pages.checked_mul(u64::try_from(page_size).ok()?)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub(crate) fn resident_set_bytes_for_pid(_pid: u32) -> Option<u64> {
    None
}

#[cfg(unix)]
fn signal_pid(pid: u32) -> Option<i32> {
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

/// Ends `pid`, a child of this kernel its caller has not reaped, with all it
/// started: its run on Linux, its run's process group on macOS (where `pid`
/// leads it). Whether its run was ended.
#[cfg(target_os = "linux")]
pub(crate) fn terminate_process_tree(pid: u32) -> bool {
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
pub(crate) fn terminate_process_tree(pid: u32) -> bool {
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
pub(crate) fn terminate_process_tree(_pid: u32) -> bool {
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
    use super::{resident_set_bytes_for_pid, KernelProcessHealthSnapshot};

    #[cfg(unix)]
    #[test]
    fn process_signal_targets_reject_special_and_overflow_pids() {
        for pid in [0, 1, i32::MAX as u32 + 1, u32::MAX] {
            assert_eq!(super::signal_pid(pid), None, "unsafe signal target {pid}");
            assert!(!super::process_running(pid));
            assert!(!super::terminate_process_tree(pid));
        }
        assert_eq!(super::signal_pid(2), Some(2));
        assert_eq!(super::signal_pid(i32::MAX as u32), Some(i32::MAX));
    }

    /// The tree is the child's run: a descendant in a session of its own ends too.
    #[cfg(target_os = "linux")]
    #[test]
    fn terminating_a_process_tree_ends_its_descendants_at_once() {
        use std::io::{BufRead, BufReader};
        let run = crate::runtime::process_resources::Run::new("tree-test").unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "setsid sleep 60 & echo $!; wait"])
            .stdout(std::process::Stdio::piped());
        let mut child = crate::process_spawn::spawn_command(command, &run).unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let descendant: u32 = line.trim().parse().unwrap();
        let alive = |pid: u32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.split_once(") ").unwrap().1.starts_with('Z'))
        };
        assert!(alive(descendant));
        let started = std::time::Instant::now();
        assert!(super::terminate_process_tree(child.id()));
        let _ = child.wait();
        assert!(!alive(descendant), "the descendant survived the tree kill");
        assert!(started.elapsed() < std::time::Duration::from_millis(900));
    }

    #[test]
    fn kernel_process_health_reports_current_pid() {
        let snapshot = KernelProcessHealthSnapshot::current();

        assert_eq!(snapshot.process_id, std::process::id());
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
        assert!(snapshot.current_resident_set_bytes.is_some());
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
        assert!(resident_set_bytes_for_pid(std::process::id()).is_some());
    }

    #[test]
    fn get_daemon_health_includes_cpu_attribution_for_all_subsystems() {
        use crate::local::test_support::LocalRouterTestHarness;
        use crate::local::{GetDaemonHealthRequest, LocalDaemonRequest, LocalDaemonResponse};

        let harness = LocalRouterTestHarness::new();
        let LocalDaemonResponse::SessionCreated { session, .. } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                harness.fixture_session_request("cpu-health-fixture"),
            ))
            .expect("create session should succeed")
        else {
            panic!("expected SessionCreated");
        };
        harness.pump_transport_runtime();
        let _ = harness
            .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().to_string(),
                    agent_ids: None,
                    latest_prompt_count: Some(10),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: false,
                },
            ))
            .expect("history outline should succeed");

        let LocalDaemonResponse::DaemonHealth { projection } = harness
            .dispatch(LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest))
            .expect("GetDaemonHealth should succeed")
        else {
            panic!("expected DaemonHealth");
        };

        let process_json =
            serde_json::to_value(&projection.process).expect("process health should serialize");
        let cpu = process_json
            .get("cpu")
            .and_then(serde_json::Value::as_object)
            .expect("GetDaemonHealth process snapshot must include cpu attribution");
        assert!(
            cpu.get("thread_count")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|count| count >= 1),
            "expected positive thread_count in {cpu:?}"
        );
        assert!(
            cpu.get("tokio_worker_threads")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|count| count >= 1),
            "expected positive tokio_worker_threads in {cpu:?}"
        );
        let subsystems = cpu
            .get("subsystems")
            .and_then(serde_json::Value::as_array)
            .expect("cpu snapshot must include subsystems array");
        let names: Vec<&str> = subsystems
            .iter()
            .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "provider_runs",
                "mcp",
                "history",
                "relay",
                "pollers",
                "durable",
                "other",
            ],
            "expected all CPU attribution subsystems in stable order"
        );
        let has_nonzero_counter = subsystems.iter().any(|entry| {
            entry
                .get("cpu_us")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                > 0
                || entry
                    .get("cpu_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
                    > 0
        });
        assert!(
            has_nonzero_counter,
            "expected at least one non-zero subsystem counter after work ran: {subsystems:?}"
        );
    }
}
