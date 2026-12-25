//! A Room that ended must leave nothing behind that stops the kernel's saving.
use super::dispatch_recovery_tests::blocked_entry;
use super::*;

fn database(runtime: &KernelRuntimeState) -> rusqlite::Connection {
    rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap()
}

/// The stored run: its status, its steps' statuses and what it says about its end.
fn stored_run(db: &rusqlite::Connection, run: &str) -> (String, Vec<String>, String) {
    let (status, payload): (String, String) = db
        .query_row(
            "SELECT status, payload_json FROM durable_workflow_runs WHERE run_id=?1",
            [run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let steps = payload["node_runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["status"].as_str().unwrap().to_string())
        .collect();
    (status, steps, payload["failure_events"].to_string())
}

fn assert_settled(runtime: &KernelRuntimeState, run: &str) {
    let (status, steps, reason) = stored_run(&database(runtime), run);
    assert_eq!(status, "Stopped");
    assert_eq!(steps, ["Stopped"]);
    assert!(
        reason.contains("Room was ended"),
        "readable reason: {reason}"
    );
    let events: serde_json::Value = serde_json::from_str(&reason).unwrap();
    assert_eq!(events[0]["kind"], "run_stopped");
    assert_eq!(events[0]["cause"], "room_ended");
}

/// Another Room is opened, used by a workflow save and ended again.
async fn assert_other_rooms_work(runtime: &KernelRuntimeState, root: &TestRoot) {
    runtime
        .owned
        .durable_state_store
        .require_writer_healthy()
        .expect("the kernel still saves");
    let path = root.0.to_string_lossy().to_string();
    let other = runtime
        .owned
        .session_store
        .write()
        .create_session(crate::session::CreateSessionRequest::new(&path, &path))
        .expect("another Room opens");
    runtime
        .owned
        .persist_workflow_runtime_session(other.id(), "other_room_saves")
        .expect("another Room saves");
    runtime
        .end_session(other.id())
        .await
        .expect("another Room ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_room_with_a_waiting_run_stops_the_run_and_not_the_kernels_saving() {
    let (runtime, session, run, blocker, root) = tokio::task::block_in_place(blocked_entry);
    runtime.end_session(&session).await.unwrap();
    let _ = tokio::task::block_in_place(|| runtime.fixture_app_event_pass());
    assert_other_rooms_work(&runtime, &root).await;
    assert_settled(&runtime, &run);
    let config = runtime.owned.config_projection.snapshot();
    assert!(runtime
        .owned
        .durable_state_store
        .pending_workflow_dispatch_sessions(&config.daemon_id, None, 8)
        .unwrap()
        .is_empty());
    drop(blocker);
    drop(runtime);
    let runtime = tokio::task::block_in_place(|| {
        let runtime = runtime_state_from_app(DaemonApp::bootstrap(config).unwrap());
        let _ = runtime.fixture_app_event_pass();
        runtime
    });
    assert_other_rooms_work(&runtime, &root).await;
    assert_settled(&runtime, &run);
}

/// v0.1.0 ended the Room and left its waiting run as it was: with that state
/// every start of the kernel stopped saving again after its first pass.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_an_older_kernel_left_in_an_ended_room_is_settled_at_the_start() {
    let (runtime, session, run, blocker, root) = tokio::task::block_in_place(blocked_entry);
    let config = runtime.owned.config_projection.snapshot();
    let mut room = serde_json::to_value(
        runtime
            .owned
            .session_store
            .get_session(&session)
            .unwrap()
            .durable_runtime_snapshot(),
    )
    .unwrap();
    room["status"] = serde_json::json!("Ended");
    assert_eq!(room["workflow_runs"][0]["status"], "Waiting");
    let db = database(&runtime);
    drop(blocker);
    drop(runtime);
    db.execute(
        "INSERT INTO durable_state_events(event_id,kind,subject_id,timestamp_ms,payload_json) VALUES('older-kernel-end','session.ended',?1,?2,?3)",
        rusqlite::params![
            session,
            crate::session::unix_epoch_ms() as i64,
            serde_json::json!({"session": room, "reason": "runtime_end_session"}).to_string()
        ],
    )
    .unwrap();
    assert_eq!(stored_run(&db, &run).0, "Waiting");
    drop(db);
    let runtime = tokio::task::block_in_place(|| {
        let runtime = runtime_state_from_app(DaemonApp::bootstrap(config).unwrap());
        let _ = runtime.fixture_app_event_pass();
        runtime
    });
    assert_other_rooms_work(&runtime, &root).await;
    assert_settled(&runtime, &run);
    let stored: String = database(&runtime)
        .query_row(
            "SELECT payload FROM retired_sessions WHERE session_id=?1",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !stored.contains("BlockedOnWorkspaceClaim"),
        "a reopened Room must not bring the run back"
    );
}

/// Whatever made the save fail: the store refused it and kept nothing, so the
/// kernel goes on saving, and the run is settled once the save works again.
#[test]
fn a_refused_save_of_a_failed_entry_does_not_stop_the_kernels_saving() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let db = database(&runtime);
    db.execute_batch("CREATE TRIGGER refuse_failed_entry BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' BEGIN SELECT RAISE(ABORT,'refused save'); END;").unwrap();
    runtime.owned.agent_store.remove_session_agents(&session);
    let _ = runtime.fixture_app_event_pass();
    runtime
        .owned
        .durable_state_store
        .require_writer_healthy()
        .expect("a refused save leaves the kernel saving");
    assert_eq!(stored_run(&db, &run).0, "Waiting");
    db.execute_batch("DROP TRIGGER refuse_failed_entry")
        .unwrap();
    let _ = runtime.fixture_app_event_pass();
    assert_eq!(stored_run(&db, &run).0, "Failed");
    drop(blocker);
}

/// The other side of the refused save: when the commit itself fails, nobody
/// knows what was kept, and the kernel must still stop saving.
#[test]
fn an_entry_whose_save_has_an_unknown_outcome_still_stops_the_kernels_saving() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    for (operation, stops) in [
        ("durable_state.commit_write", false),
        ("durable_state.await_write", true),
    ] {
        let error = DaemonError::LocalTransport {
            operation,
            message: "injected".into(),
        };
        runtime
            .owned
            .workflow_entry_not_saved(&session, &run, &error);
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .require_writer_healthy()
                .is_err(),
            stops,
            "{operation}"
        );
    }
    drop(blocker);
}

/// An agent of the Room ends it, and the kernel is gone right after the end was
/// stored: nothing else of the end has run.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_lost_right_after_an_agent_ended_the_room_starts_without_the_waiting_run() {
    let (runtime, session, run, blocker, root) = tokio::task::block_in_place(blocked_entry);
    let agent = runtime.owned.agent_store.get_session_agents(&session)[0].clone();
    let end = crate::local::LocalDaemonRequest::EndSession(crate::local::EndSessionRequest {
        session_id: session.clone(),
    });
    runtime
        .authorize_room_agent_request(agent.id(), &end)
        .expect("the owner's agent may end the Room");
    let ended = runtime.owned.session_end_snapshot(&session).unwrap();
    runtime
        .append_session_durable_event("session.ended", &ended, "runtime_end_session")
        .await
        .unwrap();
    let config = runtime.owned.config_projection.snapshot();
    drop(blocker);
    drop(runtime);
    let runtime = tokio::task::block_in_place(|| {
        let runtime = runtime_state_from_app(DaemonApp::bootstrap(config).unwrap());
        let _ = runtime.fixture_app_event_pass();
        runtime
    });
    assert_other_rooms_work(&runtime, &root).await;
    assert_settled(&runtime, &run);
}

/// A save of the Room's runs that was prepared before the end and arrives after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_save_of_an_ended_room_does_not_open_its_run_again() {
    let (runtime, session, run, blocker, root) = tokio::task::block_in_place(blocked_entry);
    let before_the_end = runtime.owned.session_store.get_session(&session).unwrap();
    assert_eq!(
        before_the_end.workflow_runs()[0].status(),
        crate::session::WorkflowRunStatus::Waiting
    );
    runtime.end_session(&session).await.unwrap();
    runtime
        .owned
        .durable_state_store
        .persist_workflow_runtime_transition(&before_the_end, "late_save")
        .unwrap();
    assert_settled(&runtime, &run);
    let _ = tokio::task::block_in_place(|| runtime.fixture_app_event_pass());
    assert_other_rooms_work(&runtime, &root).await;
    drop(blocker);
}

/// The Room ends right after the first prompt of its run was admitted: the entry
/// can no longer be scheduled, but its outcome is stored with the Room's end.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_right_after_the_first_prompt_was_admitted_does_not_stop_the_kernels_saving() {
    for (after, reported) in [("ended", true), ("reopened", true), ("deleted", false)] {
        let (runtime, session, run, blocker, root) = tokio::task::block_in_place(blocked_entry);
        drop(blocker);
        let submitted = |runtime: &KernelRuntimeState| {
            let intent = runtime.owned.workflow_entry_intent(&session, &run).unwrap();
            intent.unwrap().submitted
        };
        let _ = tokio::task::block_in_place(|| runtime.owned.workflow_retry_blocked_claims());
        assert!(submitted(&runtime), "the first prompt was admitted");
        if after == "deleted" {
            runtime.delete_session_id(&session).await.unwrap();
        } else {
            runtime.end_session(&session).await.unwrap();
            assert!(submitted(&runtime));
        }
        if after == "reopened" {
            runtime
                .restore_ended_room(&session, "test_reopen")
                .await
                .unwrap();
        }
        assert_eq!(
            runtime
                .owned
                .workflow_preserve_entry_after_failure(&session, &run),
            reported,
            "{after}"
        );
        assert_other_rooms_work(&runtime, &root).await;
        if after == "deleted" {
            continue;
        }
        assert_settled(&runtime, &run);
        database(&runtime)
            .execute(
                "UPDATE durable_workflow_dispatch_intents SET queued_json='{' WHERE run_id=?1",
                [&run],
            )
            .unwrap();
        assert!(runtime
            .owned
            .workflow_preserve_entry_after_failure(&session, &run));
        assert_other_rooms_work(&runtime, &root).await;
    }
}

/// The other side: in a Room that goes on, nobody knows what became of an admitted
/// prompt whose schedule was not saved, and the kernel must still stop saving.
#[test]
fn an_admitted_entry_of_a_room_that_goes_on_still_stops_the_kernels_saving() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    drop(blocker);
    let _ = runtime.owned.workflow_retry_blocked_claims();
    assert!(runtime
        .owned
        .workflow_preserve_entry_after_failure(&session, &run));
    assert!(runtime
        .owned
        .durable_state_store
        .require_writer_healthy()
        .is_err());
}

/// A notice's entry failed, the store refused that save, and the notice's deadline
/// passed before the next pass: the end is saved all the same.
#[test]
fn a_refused_save_of_a_failed_entry_is_saved_after_the_notices_deadline_too() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let db = database(&runtime);
    db.execute(
        "UPDATE durable_workflow_dispatch_intents SET queued_json=json_set(queued_json,'$.publication_invocation',json(?1)) WHERE run_id=?2",
        rusqlite::params![
            serde_json::json!({
                "publication_id": "fixture",
                "invocation_id": "fixture-notice",
                "transport": "workflow_notification",
                "endpoint_id": "fixture",
                "input": {"deadline_ms": crate::session::unix_epoch_ms() + 3_600_000},
                "artifacts": [],
                "caller": {},
            })
            .to_string(),
            run
        ],
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER refuse_failed_entry BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' BEGIN SELECT RAISE(ABORT,'refused save'); END;").unwrap();
    runtime.owned.agent_store.remove_session_agents(&session);
    let _ = runtime.fixture_app_event_pass();
    let in_memory = runtime.owned.session_store.get_session(&session).unwrap();
    assert_eq!(
        in_memory.workflow_runs()[0].status(),
        crate::session::WorkflowRunStatus::Failed
    );
    assert_eq!(stored_run(&db, &run).0, "Waiting");
    db.execute_batch("DROP TRIGGER refuse_failed_entry; UPDATE durable_workflow_dispatch_intents SET queued_json=json_set(queued_json,'$.publication_invocation.input.deadline_ms',1);")
        .unwrap();
    let _ = runtime.fixture_app_event_pass();
    assert_eq!(stored_run(&db, &run).0, "Failed");
    drop(blocker);
}
