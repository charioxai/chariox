//! Row 2019: the dead-man check comes right after a wake is confirmed, while its driver is still
//! arming it. The wake is watched, so it is not reported as lost.
use super::*;
use crate::runtime::state::wake_driver::verify_hook::{self, At};

/// Runs the dead-man check's source probes in that moment; the wake's state right after them.
fn check_while_arming(f: &Fixture, wake: &str) -> Arc<StdMutex<Option<String>>> {
    let seen = Arc::new(StdMutex::new(None));
    let (runtime, wake, after) = (f.runtime.clone(), wake.to_owned(), seen.clone());
    verify_hook::set(At::After, &f.room, move || {
        runtime
            .sweep_driver_liveness(crate::session::unix_epoch_ms())
            .unwrap();
        let state = runtime
            .owned
            .durable_state_store
            .agent_wake(&wake)
            .unwrap()
            .unwrap()
            .state;
        *after.lock().unwrap() = Some(state);
    });
    seen
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2019_a_running_command_is_not_lost_when_the_check_comes_while_it_is_armed() {
    use crate::runtime::state::adopted_process_wake::{self as adopted, Adoption};
    let f = fixture("adopted-armed-under-check", false).await;
    let task = f.begin("adopted-turn");
    let mut command = std::process::Command::new("sh")
        .args(["-c", "sleep 2; exit 4"])
        .spawn()
        .unwrap();
    let mut wake = f.wake(&task, "adopted-watch");
    wake.kind = adopted::KIND.into();
    wake.pid = Some(command.id());
    wake.detail = serde_json::to_value(adopted::AdoptedDetail {
        pid: command.id(),
        start_ticks: adopted::identity::stat(command.id()).unwrap().start_ticks,
        command: "sh".into(),
        adoption: Adoption::HandedOver,
        provider_wakes: false,
    })
    .unwrap();
    let seen = check_while_arming(&f, "adopted-watch");
    f.runtime.arm_wake_source(&task, &wake).unwrap();
    assert_eq!(seen.lock().unwrap().as_deref(), Some("running"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while f.wake_state("adopted-watch") == "running" && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let ended = f.store().agent_wake("adopted-watch").unwrap().unwrap();
    assert_eq!(
        ended.exit_code,
        Some(4),
        "the end of the command is what ends the wait: {ended:?}"
    );
    let _ = command.wait();
}

#[tokio::test]
async fn row2019_a_worker_terminal_is_not_unwatched_when_the_check_comes_while_it_is_armed() {
    let f = fixture("worker-terminal-armed-under-check", true).await;
    let task = f.begin("worker-terminal-turn");
    let mut wake = f.wake(&task, "worker-terminal-watch");
    wake.kind = "terminal".into();
    wake.detail = serde_json::json!({
        "terminal_id": "build", "until": [{"kind": "finished"}], "host_agent": "worker-agent"
    });
    let seen = check_while_arming(&f, "worker-terminal-watch");
    f.runtime.arm_wake_source(&task, &wake).unwrap();
    assert_eq!(seen.lock().unwrap().as_deref(), Some("running"));
}
