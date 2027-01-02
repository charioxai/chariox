//! Row 3357: a leased turn's ending is committed while its workflow run completes from its accepted
//! answer and leaves the Room for the history. The ending still finishes, or the agent's queue
//! waits behind it for ever.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_leased_turn_whose_run_already_left_the_room_is_finished() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let (run_id, node_run_id) = ("workflow-run-archived", "node-run-archived");
    let fixture = make_receipt_reconciliation_fixture_with_workflow_original(
        &relay_url,
        "ending-archived-run",
        run_id,
        node_run_id,
    )
    .await;
    let (session_id, prompt_id) = (&fixture.session_id, &fixture.dispatch.prompt_id);
    let owned = &fixture.runtime.owned;
    let reason = "the worker was lost";
    owned
        .commit_remote_prompt_ending(
            session_id,
            &fixture.agent_id,
            "worker-run",
            Some(crate::provider::ProviderRunTermination::host_lost(
                reason,
                crate::session::unix_epoch_ms(),
            )),
            None,
            Some(reason),
            None,
        )
        .expect("the ending is committed");
    {
        let mut sessions = owned.session_store.write();
        sessions
            .complete_workflow_node_run_from_output(session_id, run_id, node_run_id, None, None)
            .unwrap();
        owned
            .durable_state_store
            .persist_workflow_runtime_transition(
                &sessions.get_session(session_id).unwrap(),
                "workflow_test_completed",
            )
            .unwrap();
        let archived = sessions.archive_terminal_workflow_runs(session_id).unwrap();
        assert_eq!(archived.len(), 1, "the finished run left the Room");
    }

    fixture
        .runtime
        .resume_remote_prompt_settlement(session_id, prompt_id)
        .await
        .expect("the ending finishes without its run in the Room");

    assert!(owned
        .durable_state_store
        .pending_remote_prompt_settlement(session_id, prompt_id)
        .unwrap()
        .is_none());
    let session = owned.session_store.get_session(session_id).unwrap();
    let run = owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), session_id, run_id)
        .unwrap()
        .expect("the run is in the history");
    assert_eq!(run.status(), crate::session::WorkflowRunStatus::Completed);
    assert!(run.failure_events().is_empty(), "the finished run stays so");
}
