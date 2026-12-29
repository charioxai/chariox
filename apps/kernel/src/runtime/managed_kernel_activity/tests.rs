// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::runtime::router::CommandRouter;
use crate::DaemonApp;

// MP-08 / MP-09 / MP-10 / MP-11: paired with Cloud's core-activity-contract drill.
#[tokio::test]
#[ignore = "run with Cloud's core-activity-contract.mjs receiver"]
async fn selected_cloud_receiver_accepts_the_real_activity_producer() {
    let api_url = std::env::var("CHARIOX_ACTIVITY_CONTRACT_URL")
        .expect("start Cloud's contract receiver first");
    let reporter = ManagedKernelActivityReporter {
        binding: ManagedKernelActivityBinding {
            api_url,
            account_id: "account-1".into(),
            resource_id: "managed-env-1".into(),
            machine_id: "managed-machine-1".into(),
            kernel_id: "managed-kernel-1".into(),
            machine_credential: format!("mcred_{}", "a".repeat(43)),
        },
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let answer = reporter
        .report(AcceptedActivity {
            sequence: 7,
            working_agent_count: 2,
            activity_changed_at_ms: 1_793_620_800_000,
        })
        .await
        .expect("the selected Cloud must accept the producer's signed report");
    assert_eq!(answer.accepted_sequence, 7);
    assert_eq!(answer.working_agent_count, 2);
}

fn binding() -> ManagedKernelActivityBinding {
    ManagedKernelActivityBinding {
        api_url: "https://cloud.example.test".to_string(),
        account_id: "acct-1".to_string(),
        resource_id: "env-1".to_string(),
        machine_id: "machine-1".to_string(),
        kernel_id: "kernel-1".to_string(),
        machine_credential: "mcred_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN".to_string(),
    }
}

fn observation(
    working_agent_count: u8,
    changed_at_ms: u64,
) -> crate::runtime::state::ManagedActivityObservation {
    crate::runtime::state::ManagedActivityObservation {
        working_agent_count,
        changed_at_ms,
    }
}

#[test]
fn activity_confirmation_binds_only_the_exact_cloud_ack_to_local_transition() {
    let mut cursor = ActivityCursor::default();
    let current = observation(0, 1_000);
    let report = cursor
        .next_report_with_transition(current, 7)
        .expect("initial report should be built")
        .expect("initial report should exist");
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: report.sequence,
            working_agent_count: 1,
        })
        .expect("Cloud response should be accepted");
    assert_eq!(cursor.take_confirmed_local_transition_sequence(), None);

    let report = cursor
        .next_report_with_transition(current, 7)
        .expect("corrected report should be built")
        .expect("mismatched accepted activity requires confirmation");
    assert_eq!(report.sequence, 2);
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: report.sequence,
            working_agent_count: report.working_agent_count,
        })
        .expect("exact Cloud response should be accepted");
    assert_eq!(cursor.take_confirmed_local_transition_sequence(), Some(7));

    let report = cursor
        .next_report_with_transition(current, 8)
        .expect("new local transition should be reported")
        .expect("same visible observation with a newer durable transition must report");
    assert_eq!(report.sequence, 3);
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: report.sequence + 1,
            working_agent_count: report.working_agent_count,
        })
        .expect("Cloud may report a newer accepted sequence");
    assert_eq!(cursor.take_confirmed_local_transition_sequence(), None);
}

#[test]
fn activity_signature_matches_cloud_canonical_json_vector() {
    assert_eq!(
        canonical_activity_timestamp(1_000).expect("timestamp should format"),
        "1970-01-01T00:00:01.000Z"
    );
    assert_eq!(
            serde_json::to_string(&SignedActivity {
                account_id: "acct-1",
                environment_id: "env-1",
                kernel_id: "kernel-1",
                machine_id: "machine-1",
                activity_changed_at: "1970-01-01T00:00:01.000Z",
                working_agent_count: 3,
                sequence: 7,
            })
            .expect("activity should serialize"),
            "{\"accountId\":\"acct-1\",\"environmentId\":\"env-1\",\"kernelId\":\"kernel-1\",\"machineId\":\"machine-1\",\"activityChangedAt\":\"1970-01-01T00:00:01.000Z\",\"workingAgentCount\":3,\"sequence\":7}"
        );
    assert_eq!(
        activity_signature(&binding(), 7, 3, "1970-01-01T00:00:01.000Z")
            .expect("activity should sign"),
        "sha256:4df64b916da61a9c4f93925088e2fc19c1739a708cd2e2cc856a29c900992045"
    );
}

#[test]
fn cursor_resynchronizes_from_cloud_before_sending_a_transition() {
    let mut cursor = ActivityCursor::default();
    assert_eq!(
        cursor.next_report(observation(1, 1_000)).expect("report"),
        Some(AcceptedActivity {
            sequence: 1,
            working_agent_count: 1,
            activity_changed_at_ms: 1_000,
        })
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 9,
            working_agent_count: 0,
        })
        .expect("stale response should synchronize");
    assert_eq!(
        cursor.next_report(observation(1, 1_000)).expect("report"),
        Some(AcceptedActivity {
            sequence: 10,
            working_agent_count: 1,
            activity_changed_at_ms: 1_000,
        })
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 10,
            working_agent_count: 1,
        })
        .expect("transition should synchronize");
    assert_eq!(
        cursor.next_report(observation(1, 1_000)).expect("report"),
        None
    );
}

#[test]
fn cursor_resynchronizes_equal_first_sequence_after_restart() {
    let mut cursor = ActivityCursor::default();
    assert_eq!(
        cursor
            .next_report(observation(1, 1_000))
            .expect("restart report"),
        Some(AcceptedActivity {
            sequence: 1,
            working_agent_count: 1,
            activity_changed_at_ms: 1_000,
        })
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 1,
            working_agent_count: 0,
        })
        .expect("stored Cloud cursor should synchronize");
    assert_eq!(
        cursor
            .next_report(observation(1, 1_000))
            .expect("corrective report"),
        Some(AcceptedActivity {
            sequence: 2,
            working_agent_count: 1,
            activity_changed_at_ms: 1_000,
        })
    );
}

#[test]
fn cursor_confirms_same_count_after_cloud_resynchronization() {
    let mut cursor = ActivityCursor::default();
    assert_eq!(
        cursor
            .next_report(observation(0, 1_000))
            .expect("restart report"),
        Some(AcceptedActivity {
            sequence: 1,
            working_agent_count: 0,
            activity_changed_at_ms: 1_000,
        })
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 51,
            working_agent_count: 0,
        })
        .expect("stored Cloud cursor should synchronize");
    assert_eq!(
            cursor
                .next_report(observation(0, 1_000))
                .expect("post-start confirmation"),
            Some(AcceptedActivity {
                sequence: 52,
                working_agent_count: 0,
                activity_changed_at_ms: 1_000,
            }),
            "a replayed restart report must be followed by a fresh report even when the count is unchanged"
        );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reporter_refreshes_activity_changed_while_resynchronization_is_in_flight() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (first_request_tx, first_request_rx) = tokio::sync::oneshot::channel();
    let (release_first_tx, release_first_rx) = std::sync::mpsc::channel();
    let (second_request_tx, second_request_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        let (mut first_stream, _) = listener.accept().expect("accept first activity report");
        let first_request = read_http_request(&mut first_stream);
        first_request_tx
            .send(first_request)
            .expect("publish first activity report");
        release_first_rx
            .recv()
            .expect("release first activity response");
        write_http_response(
            &mut first_stream,
            &serde_json::json!({
                "acceptedSequence": 51,
                "workingAgentCount": 0,
            }),
        );

        let (mut second_stream, _) = listener.accept().expect("accept confirmation report");
        let second_request = read_http_request(&mut second_stream);
        write_http_response(
            &mut second_stream,
            &serde_json::json!({
                "acceptedSequence": 52,
                "workingAgentCount": 1,
            }),
        );
        second_request_tx
            .send(second_request)
            .expect("publish confirmation report");
    });

    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_runtime = runtime.clone();
    let reporter_task =
        tokio::spawn(async move { reporter.run(reporter_runtime, shutdown_rx).await });

    let first_request = tokio::time::timeout(Duration::from_secs(2), first_request_rx)
        .await
        .expect("first activity report should arrive")
        .expect("first activity fixture should stay available");
    let first_body = http_request_body(&first_request);
    assert_eq!(first_body["sequence"], 1);
    assert_eq!(first_body["workingAgentCount"], 0);

    runtime.start_active_turn_with_trace_id(
        "session-1",
        "agent-1",
        "prompt-1",
        "provider-run-1",
        "trace-1",
    );
    runtime.record_room_list_change();
    runtime.record_managed_activity_transition_for_test();
    release_first_tx
        .send(())
        .expect("release first activity response");

    let second_request = tokio::time::timeout(Duration::from_secs(2), second_request_rx)
        .await
        .expect("confirmation activity report should arrive")
        .expect("activity fixture should stay available");
    let second_body = http_request_body(&second_request);
    assert_eq!(second_body["sequence"], 52);
    assert_eq!(
        second_body["workingAgentCount"], 1,
        "the confirmation must use activity observed while the restart report was in flight"
    );

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_http_does_not_move_finished_agent_transition_time() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (first_request_tx, first_request_rx) = tokio::sync::oneshot::channel();
    let (release_first_tx, release_first_rx) = std::sync::mpsc::channel();
    let (idle_request_tx, idle_request_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        let (mut first_stream, _) = listener.accept().expect("accept active report");
        first_request_tx
            .send(http_request_body(&read_http_request(&mut first_stream)))
            .expect("publish active report");
        release_first_rx.recv().expect("release active response");
        write_http_response(
            &mut first_stream,
            &serde_json::json!({
                "acceptedSequence": 1,
                "workingAgentCount": 1,
            }),
        );

        let (mut idle_stream, _) = listener.accept().expect("accept idle report");
        let idle_request = http_request_body(&read_http_request(&mut idle_stream));
        write_http_response(
            &mut idle_stream,
            &serde_json::json!({
                "acceptedSequence": 2,
                "workingAgentCount": 0,
            }),
        );
        idle_request_tx
            .send(idle_request)
            .expect("publish idle report");
    });

    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-1")
        .expect("activate test tracking before activity");
    runtime.start_active_turn_with_trace_id(
        "session-1",
        "agent-1",
        "prompt-1",
        "provider-run-1",
        "trace-1",
    );
    runtime.record_room_list_change();
    runtime.record_managed_activity_transition_for_test();

    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_runtime = runtime.clone();
    let reporter_task =
        tokio::spawn(async move { reporter.run(reporter_runtime, shutdown_rx).await });

    let first_request = tokio::time::timeout(Duration::from_secs(2), first_request_rx)
        .await
        .expect("active report should arrive")
        .expect("activity fixture should stay available");
    assert_eq!(first_request["workingAgentCount"], 1);

    runtime.clear_prompt_activity_for_managed_activity_test("provider-run-1");
    let (_, idle_observation) = runtime
        .managed_activity_report_snapshot()
        .expect("idle transition should already be durable");
    assert_eq!(idle_observation.working_agent_count, 0);
    let expected_changed_at =
        canonical_activity_timestamp(idle_observation.changed_at_ms).expect("canonical T0");
    release_first_tx
        .send(())
        .expect("release blocked active response");

    let idle_request = tokio::time::timeout(Duration::from_secs(2), idle_request_rx)
        .await
        .expect("idle report should arrive")
        .expect("activity fixture should stay available");
    assert_eq!(idle_request["sequence"], 2);
    assert_eq!(idle_request["workingAgentCount"], 0);
    assert_eq!(idle_request["activityChangedAt"], expected_changed_at);

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_activity_persistence_failure_retries_original_transition() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (initial_request_tx, initial_request_rx) = tokio::sync::oneshot::channel();
    let (recovered_request_tx, recovered_request_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        let (mut initial_stream, _) = listener.accept().expect("accept initial report");
        let initial_request = http_request_body(&read_http_request(&mut initial_stream));
        write_http_response(
            &mut initial_stream,
            &serde_json::json!({
                "acceptedSequence": 1,
                "workingAgentCount": 0,
            }),
        );
        initial_request_tx
            .send(initial_request)
            .expect("publish initial report");

        let (mut recovered_stream, _) = listener.accept().expect("accept recovered report");
        let recovered_request = http_request_body(&read_http_request(&mut recovered_stream));
        write_http_response(
            &mut recovered_stream,
            &serde_json::json!({
                "acceptedSequence": 2,
                "workingAgentCount": 1,
            }),
        );
        recovered_request_tx
            .send(recovered_request)
            .expect("publish recovered report");
    });

    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let state_path = app.durable_state_store().path().to_path_buf();
    let app = Arc::new(Mutex::new(app));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let (retry_started_tx, mut retry_started_rx) = tokio::sync::mpsc::unbounded_channel();
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: Some(retry_started_tx),
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_runtime = runtime.clone();
    let reporter_task =
        tokio::spawn(async move { reporter.run(reporter_runtime, shutdown_rx).await });

    let initial_request = tokio::time::timeout(Duration::from_secs(2), initial_request_rx)
        .await
        .expect("initial report should arrive")
        .expect("activity fixture should stay available");
    assert_eq!(initial_request["workingAgentCount"], 0);

    let database = rusqlite::Connection::open(state_path)
        .expect("durable database should open for failure injection");
    database
        .execute_batch(
            "CREATE TRIGGER fail_managed_activity_append
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'managed_kernel.activity.changed'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected managed activity persistence failure');
                 END;",
        )
        .expect("activity persistence failure trigger should install");
    runtime.start_active_turn_with_trace_id(
        "session-1",
        "agent-1",
        "prompt-1",
        "provider-run-1",
        "trace-1",
    );
    runtime.record_managed_activity_transition_for_test();
    let transition_recorded_by = crate::session::unix_epoch_ms();
    runtime.record_room_list_change();

    let retry_delay = tokio::time::timeout(Duration::from_secs(2), retry_started_rx.recv())
        .await
        .expect("persistence retry should start")
        .expect("activity reporter should stay available");
    assert_eq!(retry_delay, MIN_RETRY_DELAY);
    assert!(!reporter_task.is_finished());
    database
        .execute_batch("DROP TRIGGER fail_managed_activity_append;")
        .expect("activity persistence failure trigger should be removed");

    let recovered_request = tokio::time::timeout(Duration::from_secs(3), recovered_request_rx)
        .await
        .expect("recovered report should arrive")
        .expect("activity fixture should stay available");
    assert_eq!(recovered_request["workingAgentCount"], 1);
    let recovered_changed_at = chrono::DateTime::parse_from_rfc3339(
        recovered_request["activityChangedAt"]
            .as_str()
            .expect("activity timestamp should be a string"),
    )
    .expect("activity timestamp should be canonical RFC3339")
    .timestamp_millis() as u64;
    assert!(recovered_changed_at <= transition_recorded_by);

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_journal_read_failure_retries_then_reports_after_repair() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (request_tx, mut request_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let request = http_request_body(&read_http_request(&mut stream));
                    write_http_response(
                        &mut stream,
                        &serde_json::json!({
                            "acceptedSequence": request["sequence"],
                            "workingAgentCount": request["workingAgentCount"],
                        }),
                    );
                    request_tx.send(request).unwrap();
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "initial report never arrived"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("activity fixture failed: {error}"),
            }
        }
    });
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let journal = app
        .durable_state_store()
        .path()
        .with_extension("managed-activity.pending.json");
    std::fs::create_dir(&journal).unwrap();
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let (retry_tx, mut retry_rx) = tokio::sync::mpsc::unbounded_channel();
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: Some(retry_tx),
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move { reporter.run(runtime, shutdown_rx).await });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), retry_rx.recv())
            .await
            .unwrap(),
        Some(MIN_RETRY_DELAY)
    );
    assert!(
        !task.is_finished(),
        "journal restore failure must retain the reporter"
    );
    assert!(
        matches!(
            request_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "no activity may be reported before journal restore succeeds"
    );
    std::fs::remove_dir(journal).unwrap();
    let request = tokio::time::timeout(Duration::from_secs(3), request_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request["workingAgentCount"], 0);
    assert_eq!(request["sequence"], 1);
    assert_eq!(
        request["signature"],
        activity_signature(
            &binding(),
            1,
            0,
            request["activityChangedAt"].as_str().unwrap()
        )
        .unwrap()
    );
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    fixture.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_journal_restore_backoff_is_shutdown_responsive() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let journal = app
        .durable_state_store()
        .path()
        .with_extension("managed-activity.pending.json");
    std::fs::create_dir(&journal).unwrap();
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1).runtime_state();
    let (retry_tx, mut retry_rx) = tokio::sync::mpsc::unbounded_channel();
    let reporter = ManagedKernelActivityReporter {
        binding: binding(),
        confirmation_wait_started: None,
        persistence_retry_started: Some(retry_tx),
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move { reporter.run(runtime, shutdown_rx).await });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), retry_rx.recv())
            .await
            .unwrap(),
        Some(MIN_RETRY_DELAY)
    );
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_millis(250), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activity_persistence_retry_wait_is_shutdown_responsive() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let state_path = app.durable_state_store().path().to_path_buf();
    let database = rusqlite::Connection::open(state_path)
        .expect("durable database should open for failure injection");
    database
        .execute_batch(
            "CREATE TRIGGER fail_managed_activity_append_on_start
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'managed_kernel.activity.changed'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected initial managed activity persistence failure');
                 END;",
        )
        .expect("initial activity failure trigger should install");
    let app = Arc::new(Mutex::new(app));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let (retry_started_tx, mut retry_started_rx) = tokio::sync::mpsc::unbounded_channel();
    let reporter = ManagedKernelActivityReporter {
        binding: binding(),
        confirmation_wait_started: None,
        persistence_retry_started: Some(retry_started_tx),
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_task = tokio::spawn(async move { reporter.run(runtime, shutdown_rx).await });

    let retry_delay = tokio::time::timeout(Duration::from_secs(2), retry_started_rx.recv())
        .await
        .expect("initial persistence retry should start")
        .expect("activity reporter should stay available");
    assert_eq!(retry_delay, MIN_RETRY_DELAY);
    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_millis(250), reporter_task)
        .await
        .expect("persistence backoff should be shutdown responsive")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    database
        .execute_batch("DROP TRIGGER fail_managed_activity_append_on_start;")
        .expect("initial activity failure trigger should be removed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reporter_backs_off_when_cloud_cursor_stays_ahead() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (unexpected_third_tx, unexpected_third_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        for accepted_sequence in [51, 60] {
            let (mut stream, _) = listener.accept().expect("accept activity report");
            let _request = read_http_request(&mut stream);
            write_http_response(
                &mut stream,
                &serde_json::json!({
                    "acceptedSequence": accepted_sequence,
                    "workingAgentCount": 0,
                }),
            );
        }

        listener
            .set_nonblocking(true)
            .expect("observe confirmation backoff");
        let deadline = std::time::Instant::now() + Duration::from_millis(750);
        let mut saw_third_request = false;
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((_stream, _)) => {
                    saw_third_request = true;
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("observe activity confirmation: {error}"),
            }
        }
        unexpected_third_tx
            .send(saw_third_request)
            .expect("publish confirmation observation");
    });

    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_task = tokio::spawn(async move { reporter.run(runtime, shutdown_rx).await });

    let saw_third_request = tokio::time::timeout(Duration::from_secs(4), unexpected_third_rx)
        .await
        .expect("confirmation observation should finish")
        .expect("activity fixture should stay available");
    assert!(
        !saw_third_request,
        "repeated ahead responses must not create an unthrottled confirmation loop"
    );

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn successful_ahead_response_uses_confirmation_backoff_not_transport_backoff() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (confirmation_tx, confirmation_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        let (mut failed_stream, _) = listener.accept().expect("accept failed activity report");
        let _request = read_http_request(&mut failed_stream);
        drop(failed_stream);

        let (mut recovered_stream, _) =
            listener.accept().expect("accept recovered activity report");
        let _request = read_http_request(&mut recovered_stream);
        write_http_response(
            &mut recovered_stream,
            &serde_json::json!({
                "acceptedSequence": 51,
                "workingAgentCount": 0,
            }),
        );
        let accepted_at = std::time::Instant::now();

        let (mut confirmation_stream, _) = listener.accept().expect("accept confirmation");
        let confirmation = http_request_body(&read_http_request(&mut confirmation_stream));
        write_http_response(
            &mut confirmation_stream,
            &serde_json::json!({
                "acceptedSequence": 52,
                "workingAgentCount": 0,
            }),
        );
        confirmation_tx
            .send((accepted_at.elapsed(), confirmation))
            .expect("publish recovered confirmation");
    });

    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_task = tokio::spawn(async move { reporter.run(runtime, shutdown_rx).await });

    let (confirmation_delay, confirmation) =
        tokio::time::timeout(Duration::from_secs(5), confirmation_rx)
            .await
            .expect("recovered confirmation should arrive")
            .expect("activity fixture should stay available");
    assert_eq!(confirmation["sequence"], 52);
    assert_eq!(confirmation["workingAgentCount"], 0);
    assert!(
            confirmation_delay < Duration::from_millis(1_800),
            "transport failures must not inflate the first successful confirmation delay: {confirmation_delay:?}"
        );

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_activity_transition_wakes_confirmation_backoff() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind activity fixture");
    let address = listener.local_addr().expect("activity fixture address");
    let (wait_started_tx, mut wait_started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (transition_confirmation_tx, transition_confirmation_rx) = tokio::sync::oneshot::channel();
    let fixture = std::thread::spawn(move || {
        for accepted_sequence in [51, 60, 70] {
            let (mut stream, _) = listener.accept().expect("accept activity report");
            let _request = read_http_request(&mut stream);
            write_http_response(
                &mut stream,
                &serde_json::json!({
                    "acceptedSequence": accepted_sequence,
                    "workingAgentCount": 0,
                }),
            );
        }
        let (mut stream, _) = listener.accept().expect("accept transition confirmation");
        let confirmation = http_request_body(&read_http_request(&mut stream));
        write_http_response(
            &mut stream,
            &serde_json::json!({
                "acceptedSequence": 71,
                "workingAgentCount": 1,
            }),
        );
        transition_confirmation_tx
            .send(confirmation)
            .expect("publish transition confirmation");
    });

    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let mut activity_binding = binding();
    activity_binding.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity_binding,
        confirmation_wait_started: Some(wait_started_tx),
        persistence_retry_started: None,
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let reporter_runtime = runtime.clone();
    let reporter_task =
        tokio::spawn(async move { reporter.run(reporter_runtime, shutdown_rx).await });

    for expected_delay in [
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(4),
    ] {
        let actual_delay = tokio::time::timeout(Duration::from_secs(6), wait_started_rx.recv())
            .await
            .expect("confirmation wait should start")
            .expect("activity reporter should stay available");
        assert_eq!(actual_delay, expected_delay);
    }
    runtime.start_active_turn_with_trace_id(
        "session-1",
        "agent-1",
        "prompt-1",
        "provider-run-1",
        "trace-1",
    );
    runtime.record_room_list_change();
    runtime.record_managed_activity_transition_for_test();

    let confirmation = tokio::time::timeout(Duration::from_secs(1), transition_confirmation_rx)
        .await
        .expect("real activity transition should wake confirmation backoff")
        .expect("activity fixture should stay available");
    assert_eq!(confirmation["sequence"], 71);
    assert_eq!(confirmation["workingAgentCount"], 1);

    shutdown_tx.send(true).expect("stop activity reporter");
    tokio::time::timeout(Duration::from_secs(2), reporter_task)
        .await
        .expect("activity reporter should stop")
        .expect("activity reporter task should not panic")
        .expect("activity reporter should succeed");
    fixture.join().expect("activity fixture should stop");
}

fn read_http_request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("activity fixture timeout");
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).expect("read activity request");
        assert!(read > 0, "activity request ended before its body arrived");
        request.extend_from_slice(&buffer[..read]);
        let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        if request.len() >= header_end + 4 + content_length {
            return String::from_utf8(request).expect("activity request UTF-8");
        }
    }
}

fn http_request_body(request: &str) -> serde_json::Value {
    let (_, body) = request
        .split_once("\r\n\r\n")
        .expect("activity request body");
    serde_json::from_str(body).expect("activity request JSON")
}

fn write_http_response(stream: &mut TcpStream, body: &serde_json::Value) {
    let body = body.to_string();
    let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body,
        );
    stream
        .write_all(response.as_bytes())
        .expect("write activity response");
}

#[test]
fn cursor_replays_initial_report_after_lost_acknowledgement() {
    let mut cursor = ActivityCursor::default();
    let initial = AcceptedActivity {
        sequence: 1,
        working_agent_count: 0,
        activity_changed_at_ms: 1_000,
    };
    assert_eq!(
        cursor
            .next_report(observation(0, 1_000))
            .expect("initial report"),
        Some(initial)
    );
    assert_eq!(
        cursor
            .next_report(observation(1, 2_000))
            .expect("retry after local transition"),
        Some(initial),
        "the pending report and its transition timestamp must not change before acknowledgement"
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 1,
            working_agent_count: 0,
        })
        .expect("initial report should be acknowledged");
    assert_eq!(
        cursor
            .next_report(observation(1, 2_000))
            .expect("new transition"),
        Some(AcceptedActivity {
            sequence: 2,
            working_agent_count: 1,
            activity_changed_at_ms: 2_000,
        })
    );
}

#[test]
fn cursor_preserves_later_pending_report_across_aba_change() {
    let mut cursor = ActivityCursor::default();
    cursor
        .next_report(observation(1, 1_000))
        .expect("initial report");
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 1,
            working_agent_count: 1,
        })
        .expect("initial report should be acknowledged");

    let idle = AcceptedActivity {
        sequence: 2,
        working_agent_count: 0,
        activity_changed_at_ms: 2_000,
    };
    assert_eq!(
        cursor
            .next_report(observation(0, 2_000))
            .expect("idle report"),
        Some(idle)
    );
    assert_eq!(
        cursor
            .next_report(observation(1, 3_000))
            .expect("retry after ABA change"),
        Some(idle),
        "the acknowledged Cloud state must be repaired before the latest local state"
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 2,
            working_agent_count: 0,
        })
        .expect("idle report should be acknowledged");
    assert_eq!(
        cursor
            .next_report(observation(1, 3_000))
            .expect("active correction"),
        Some(AcceptedActivity {
            sequence: 3,
            working_agent_count: 1,
            activity_changed_at_ms: 3_000,
        })
    );
}

#[test]
fn cursor_reports_later_idle_transition_after_unobserved_busy_cycle() {
    let mut cursor = ActivityCursor::default();
    let first_idle = cursor
        .next_report(observation(0, 1_000))
        .expect("initial idle report")
        .expect("initial idle report should exist");
    assert_eq!(
        cursor
            .next_report(observation(1, 2_000))
            .expect("busy transition while request is pending"),
        Some(first_idle)
    );
    assert_eq!(
        cursor
            .next_report(observation(0, 3_000))
            .expect("later idle while request is pending"),
        Some(first_idle)
    );
    cursor
        .accept_response(ReportActivityResponse {
            accepted_sequence: 1,
            working_agent_count: 0,
        })
        .expect("first idle should be acknowledged");
    assert_eq!(
        cursor
            .next_report(observation(0, 3_000))
            .expect("later idle transition"),
        Some(AcceptedActivity {
            sequence: 2,
            working_agent_count: 0,
            activity_changed_at_ms: 3_000,
        }),
        "the intervening busy cycle must reset the idle transition clock"
    );
}

#[test]
fn reporter_starts_only_for_an_exact_confirmed_managed_kernel() {
    let mut config = DaemonConfig::for_tests();
    config.host_machine_id = "machine-1".to_string();
    config.daemon_id = "kernel-1".to_string();
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        kernel_id: None,
        kernel_credential: None,
        kernel_public_key_thumbprint: None,
        api_url: "https://cloud.example.test".to_string(),
        account_id: "acct-1".to_string(),
        machine_id: Some("machine-1".to_string()),
        machine_credential: Some("mcred_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN".to_string()),
        ..PersistedCloudRelayProfile::default()
    });
    let registration = ConfirmedManagedKernelRegistration {
        environment_id: "env-1".to_string(),
        machine_id: "machine-1".to_string(),
        kernel_id: "kernel-1".to_string(),
        context_plan: None,
    };
    assert!(ManagedKernelActivityReporter::from_runtime(&config, None)
        .expect("ordinary kernel should not fail")
        .is_none());
    assert!(
        ManagedKernelActivityReporter::from_runtime(&config, Some(&registration))
            .expect("managed kernel should configure")
            .is_some()
    );

    config.host_machine_id = "different-machine".to_string();
    assert!(ManagedKernelActivityReporter::from_runtime(&config, Some(&registration)).is_err());
}
mod upload;
mod working_agents;
