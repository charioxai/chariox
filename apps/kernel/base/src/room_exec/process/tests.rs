use super::*;
use crate::runtime::process_resources::LaunchAdmission;
use std::sync::mpsc;
use std::time::Instant;

/// How long a stand-in for worker cleanup keeps the process-resources registry.
const REGISTRY_HELD: Duration = Duration::from_millis(1500);
/// The runtime must keep ticking this closely while the registry is held.
const RUNTIME_STALL_BOUND: Duration = Duration::from_millis(500);

#[tokio::test(flavor = "current_thread")]
async fn supervise_keeps_the_runtime_running_while_cleanup_holds_the_registry() {
    let dir = std::env::temp_dir().join(format!("supervise-lock-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let argv = vec!["/bin/sleep".to_string(), "30".to_string()];
    let intent = super::super::LaunchIntent {
        exec_id: "supervise-lock".into(),
        session_id: "supervise-lock".into(),
        owner_user_id: "owner".into(),
        acting_agent: None,
        agent_run_id: None,
        owner_gateway_reach: false,
        cwd: dir.clone(),
        command: argv.clone(),
        timeout_ms: None,
        for_a_guest: None,
    };
    let admission = LaunchAdmission::limited(512 << 20, u64::MAX);
    let permit = admission
        .reserve("supervise-lock", &argv, &dir, false)
        .unwrap();
    let mut process = spawn(&dir, &argv, &permit, &intent).unwrap();
    let mut permit = Some(permit);
    let (cancel_tx, mut cancel) = watch::channel(None);

    // The holder releases by itself, so a stalled runtime cannot hang the test.
    let (held_tx, held_rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        crate::runtime::process_resources::with_registry_held(|| {
            held_tx.send(()).unwrap();
            std::thread::sleep(REGISTRY_HELD);
        })
    });
    held_rx.recv_timeout(Duration::from_secs(10)).unwrap();

    let supervising = tokio::spawn(async move {
        let phase = PhaseTracker::new("supervise-lock", tokio::time::Instant::now());
        phase.transition(ExecPhase::Running);
        let (outcome, _) = supervise(&mut process, &mut cancel, &mut permit, None, &phase).await;
        (outcome, permit)
    });
    let started = Instant::now();
    let mut last_tick = started;
    let mut widest_gap = Duration::ZERO;
    // Covers supervise's first sample (250 ms in) through most of the hold.
    while started.elapsed() < REGISTRY_HELD - Duration::from_millis(250) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = Instant::now();
        widest_gap = widest_gap.max(now - last_tick);
        last_tick = now;
    }
    holder.join().unwrap();
    cancel_tx.send_replace(Some(CancelReason::Canceled));
    let (outcome, permit) = tokio::time::timeout(Duration::from_secs(10), supervising)
        .await
        .expect("supervise must end after cancel")
        .unwrap();
    drop(permit);
    std::fs::remove_dir_all(dir).unwrap();

    assert!(
        matches!(outcome, ExecOutcome::Signaled { .. }),
        "canceled sleep must be signaled, got {outcome:?}"
    );
    assert!(
        widest_gap < RUNTIME_STALL_BOUND,
        "the runtime stalled for {widest_gap:?} while supervise sampled with the registry held"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn supervise_times_out_during_running_even_while_observe_is_blocked_on_registry() {
    let dir =
        std::env::temp_dir().join(format!("supervise-timeout-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let argv = vec!["/bin/sleep".to_string(), "30".to_string()];
    let intent = super::super::LaunchIntent {
        exec_id: "supervise-timeout".into(),
        session_id: "supervise-timeout".into(),
        owner_user_id: "owner".into(),
        acting_agent: None,
        agent_run_id: None,
        owner_gateway_reach: false,
        cwd: dir.clone(),
        command: argv.clone(),
        timeout_ms: Some(350),
        for_a_guest: None,
    };
    let admission = LaunchAdmission::limited(512 << 20, u64::MAX);
    let permit = admission
        .reserve("supervise-timeout", &argv, &dir, false)
        .unwrap();
    let mut process = spawn(&dir, &argv, &permit, &intent).unwrap();
    let mut permit = Some(permit);
    let (_cancel_tx, mut cancel) = watch::channel(None);

    let (held_tx, held_rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        crate::runtime::process_resources::with_registry_held(|| {
            held_tx.send(()).unwrap();
            std::thread::sleep(REGISTRY_HELD);
        })
    });
    held_rx.recv_timeout(Duration::from_secs(10)).unwrap();

    let started = Instant::now();
    let phase = PhaseTracker::new("supervise-timeout", tokio::time::Instant::now());
    phase.transition(ExecPhase::Running);
    let deadline = Some((
        tokio::time::Instant::now() + Duration::from_millis(350),
        350,
    ));
    let (outcome, _) = supervise(&mut process, &mut cancel, &mut permit, deadline, &phase).await;
    let elapsed = started.elapsed();

    holder.join().unwrap();
    drop(permit);
    std::fs::remove_dir_all(dir).unwrap();

    let encoded = serde_json::to_value(&outcome).unwrap();
    assert_eq!(encoded["kind"], "timed_out", "{encoded}");
    assert_eq!(
        encoded["phase"], "running",
        "timeout during supervise must name running phase: {encoded}"
    );
    assert!(
        elapsed < Duration::from_millis(1_100),
        "supervise stalled past its 350ms deadline while held.observe() waited on the registry ({elapsed:?})"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn exit_status_is_strictly_bounded_for_an_unkilled_child() {
    let dir =
        std::env::temp_dir().join(format!("exit-status-bound-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let argv = vec!["/bin/sleep".to_string(), "30".to_string()];
    let intent = super::super::LaunchIntent {
        exec_id: "exit-status-bound".into(),
        session_id: "exit-status-bound".into(),
        owner_user_id: "owner".into(),
        acting_agent: None,
        agent_run_id: None,
        owner_gateway_reach: false,
        cwd: dir.clone(),
        command: argv.clone(),
        timeout_ms: None,
        for_a_guest: None,
    };
    let admission = LaunchAdmission::limited(512 << 20, u64::MAX);
    let permit = admission
        .reserve("exit-status-bound", &argv, &dir, false)
        .unwrap();
    let mut process = spawn(&dir, &argv, &permit, &intent).unwrap();

    // Do not kill the child: exit_status() must bound its post-kill wait instead of spinning forever.
    let result = tokio::time::timeout(Duration::from_secs(6), process.exit_status()).await;

    let _ = process.child.start_kill();
    process.domain.end_processes();
    let _ = process.child.try_wait();
    drop(process);
    drop(permit);
    std::fs::remove_dir_all(dir).unwrap();

    let status =
        result.expect("exit_status must return within its own bound rather than spin forever");
    let err = status.expect_err("an unkilled child must fail with a bounded timeout error");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(
        err.to_string().contains("cleanup"),
        "bounded exit_status timeout must name cleanup phase: {err}"
    );
}
