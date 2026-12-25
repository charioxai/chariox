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
