//! A worker's refusal of a leased dispatch ends the home's turn: the write that removes the
//! prompt keeps what is left of that ending, so a home that stops or fails right after it still
//! records the failed turn, blocks its task and fails its workflow node, each once.
use super::*;

const REJECTION: crate::transport::relay_peer::LeasedPromptRejection =
    crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing;
const REASON: &str = "Install it on that machine.";

fn rejection() -> DaemonError {
    DaemonError::RemotePromptRejected { reason: REJECTION }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restarted_home_finishes_the_rejection_cases() {
    // The home stops right after the write that removed the refused prompt: the restarted home
    // records the failed turn once and blocks its task once, before its queued successor starts.
    {
        eprintln!("case: a_home_stopped_after_committing_a_dispatch_rejection_blocks_its_task_once_after_restart");
        restarted_home_finishes_the_rejection(false, false).await;
        // The home stops after the refusal's history: the restart blocks the task without a second
        // error row or failed turn.
    }
    {
        eprintln!("case: a_home_stopped_after_a_rejections_history_blocks_its_task_without_a_second_failed_turn");
        restarted_home_finishes_the_rejection(false, true).await;
        // The same stop for a workflow node's turn: its node fails once with the refusal.
    }
    {
        eprintln!(
        "case: a_workflow_turn_whose_home_stopped_after_its_rejection_fails_its_node_after_restart"
    );
        restarted_home_finishes_the_rejection(true, false).await;
    }
}

// The refusal's own run fails to block the task after the commit: the receipt retry of the same
// home finishes the rejection from its record, without a second failed turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejection_whose_task_block_failed_is_finished_by_the_receipt_retry() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = make_receipt_reconciliation_fixture(&relay_url, "rejection-retry").await;
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let prompt_id = fixture.dispatch.prompt_id.clone();
    begin_working_task(&fixture.runtime, &session_id, &agent_id, &prompt_id);
    let fault = rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
        .expect("durable store should open");
    fault
        .execute_batch(
            "CREATE TRIGGER fail_rejection_block BEFORE INSERT ON agent_interrupted_blocks
             BEGIN SELECT RAISE(FAIL, 'injected task block failure'); END;",
        )
        .expect("fault trigger should install");
    // Whatever this run reports, the block failed: the retry below must finish the rest.
    let _ = fixture
        .runtime
        .settle_verified_remote_prompt_rejection(&fixture.dispatch, rejection())
        .await;
    let session = fixture
        .runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("home session should remain available");
    assert!(
        fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none(),
        "the refused prompt is gone from the home"
    );
    fault
        .execute_batch("DROP TRIGGER fail_rejection_block;")
        .expect("fault trigger should drop");
    fixture
        .runtime
        .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
    wait_for_the_record_to_finish(&fixture.runtime, &session_id, &prompt_id).await;
    assert_rejection_finished(
        &fixture.runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        RefusedTurnEnd::TaskBlocked,
    );
}

// Review P1 (#1850 r9), same commit for a refusal: the agent still holds an earlier worker run
// and the refusal's ending cannot finish yet (its task block and any separate unbinding write
// fail). The refusal's own commit already cleared that run; the home then finishes the refusal
// once by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_clears_its_worker_run_in_its_own_commit() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = make_receipt_reconciliation_fixture(&relay_url, "refusal-unbinding").await;
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let prompt_id = fixture.dispatch.prompt_id.clone();
    begin_working_task(&fixture.runtime, &session_id, &agent_id, &prompt_id);
    let owned = &fixture.runtime.owned;
    owned
        .agent_store
        .set_remote_execution_active_worker_provider_run_id(
            &agent_id,
            Some("worker-run-earlier".to_string()),
        )
        .expect("the earlier worker run should bind");
    let fault = rusqlite::Connection::open(owned.durable_state_store.path())
        .expect("durable store should open");
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER fail_refusal_unbinding BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.updated' AND NEW.subject_id = '{agent_id}'
               AND json_extract(NEW.payload_json, '$.source') = 'remote_worker_run_changed'
               AND json_extract(NEW.payload_json,
                   '$.agent.remote_execution.active_worker_provider_run_id') IS NULL
             BEGIN SELECT RAISE(FAIL, 'injected worker run unbinding failure'); END;
             CREATE TRIGGER fail_rejection_block BEFORE INSERT ON agent_interrupted_blocks
             BEGIN SELECT RAISE(FAIL, 'injected task block failure'); END;"
        ))
        .expect("fault triggers should install");
    let _ = fixture
        .runtime
        .settle_verified_remote_prompt_rejection(&fixture.dispatch, rejection())
        .await;
    let session = owned
        .session_store
        .get_session(&session_id)
        .expect("home session should remain available");
    assert!(
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none(),
        "the refused prompt is gone from the home"
    );
    assert!(
        owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some(),
        "the refusal is committed and not finished yet"
    );
    assert_eq!(
        owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.clone()),
        None,
        "the refusal's commit clears the run the agent held"
    );
    fault
        .execute_batch("DROP TRIGGER fail_refusal_unbinding; DROP TRIGGER fail_rejection_block;")
        .expect("fault triggers should drop");
    // Nothing else starts a retry here.
    wait_for_the_record_to_finish(&fixture.runtime, &session_id, &prompt_id).await;
    assert_rejection_finished(
        &fixture.runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        RefusedTurnEnd::TaskBlocked,
    );
}

// The worker refuses the submission itself and the refusal's task block fails once: the home
// finishes the committed refusal by itself, without a receipt retry or a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_refusal_whose_task_block_failed_is_finished_without_a_restart() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = make_receipt_reconciliation_fixture(&relay_url, "direct-refusal").await;
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let prompt_id = fixture.dispatch.prompt_id.clone();
    begin_working_task(&fixture.runtime, &session_id, &agent_id, &prompt_id);
    let fault = rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
        .expect("durable store should open");
    fault
        .execute_batch(
            "CREATE TRIGGER fail_direct_refusal_block BEFORE INSERT ON agent_interrupted_blocks
             BEGIN SELECT RAISE(FAIL, 'injected task block failure'); END;",
        )
        .expect("fault trigger should install");
    fixture
        .runtime
        .spawn_remote_prompt_dispatch(fixture.dispatch.clone());
    let submission = receive_fake_worker_peer_request(
        &listener,
        &fixture.worker_id,
        &fixture.worker_machine_id,
        &fixture.worker_public_key,
        &fixture.worker_private_key,
        None,
    )
    .await;
    assert!(
        matches!(
            submission.request,
            crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt { .. }
        ),
        "the home submits the turn"
    );
    send_fake_worker_peer_error(
        submission,
        &fixture.worker_id,
        "action_not_allowed",
        "the worker refuses this turn",
    )
    .await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while !crate::runtime::state::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(&format!("{session_id}/{prompt_id}"))
        .contains("rejected_ending_unfinished")
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the refusal's own run never failed its task block"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        fixture
            .runtime
            .owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some(),
        "the refusal whose task block failed keeps its record"
    );
    fault
        .execute_batch("DROP TRIGGER fail_direct_refusal_block;")
        .expect("fault trigger should drop");
    // Nothing else starts a retry here: no receipt reconciliation, no restart.
    wait_for_the_record_to_finish(&fixture.runtime, &session_id, &prompt_id).await;
    assert_rejection_finished_with_reason(
        &fixture.runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        RefusedTurnEnd::TaskBlocked,
        "could not start the provider",
    );
}

// Row 1894: the refused turn's blocked task holds the queue. The person's next message lets it go
// on, oldest first, and the turn that starts replaces the refused one. A question the agent asked
// is not replaced: the queue waits for its answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_next_message_releases_the_queue_of_a_refused_turn() {
    for asked in [false, true] {
        the_next_message_after_a_refusal(asked).await;
    }
}

async fn the_next_message_after_a_refusal(asked: bool) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let suffix = format!("refusal-next-message-{asked}");
    let fixture = make_receipt_reconciliation_fixture(&relay_url, &suffix).await;
    let (session_id, agent_id) = (fixture.session_id.clone(), fixture.agent_id.clone());
    let prompt_id = fixture.dispatch.prompt_id.clone();
    let owned = &fixture.runtime.owned;
    begin_working_task(&fixture.runtime, &session_id, &agent_id, &prompt_id);
    fixture
        .runtime
        .finish_remote_prompt_dispatch(fixture.dispatch.clone(), Err(rejection()))
        .await
        .expect_err("the refusal stays this dispatch's result");
    let task = || {
        owned
            .durable_state_store
            .agent_task(&prompt_id)
            .unwrap()
            .expect("the refused turn's task is kept")
    };
    assert_eq!(task().state, ExecutionState::Blocked);
    if asked {
        owned
            .durable_state_store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: prompt_id.clone(),
                prompt: prompt_id.clone(),
                reason: "Which branch?".into(),
                reply: None,
            })
            .expect("the agent asks on its blocked task");
    }
    let parts = || {
        let session = owned.session_store.get_session(&session_id).unwrap();
        owned.prompt_state_owner.state_parts(&session, &agent_id)
    };
    assert_eq!(
        parts().1.len(),
        1,
        "one message waits behind the refused turn"
    );

    fixture
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "after-the-refusal",
                &fixture.dispatch.source_attachment_id,
                &agent_id,
                "the person's next message",
                crate::session::PromptStatus::Queued,
            )
            .with_source_attribution("the-persons-page", crate::session::DEFAULT_LOCAL_USER_ID),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("the next message is taken");
    if asked {
        // A start that the hold let through would run now.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let (active, queued) = parts();
        assert!(active.is_none(), "the question holds the queue: {active:?}");
        assert_eq!(queued.len(), 2);
        assert_eq!(task().state, ExecutionState::Blocked);
        return;
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while task().state != ExecutionState::Cancelled {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the next message never replaced the refused turn: {:?}",
            parts()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (active, queued) = parts();
    assert_eq!(
        active.map(|prompt| prompt.id().to_string()),
        Some(fixture.successor_prompt_id.clone()),
        "the message that waited goes first"
    );
    assert_eq!(
        queued
            .iter()
            .map(|prompt| prompt.prompt())
            .collect::<Vec<_>>(),
        ["the person's next message"]
    );
}

// The refusal's own run fails to write its workflow node's failure: the node stays as it was
// with the record, and the receipt retry fails it once with the refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejection_whose_node_failure_write_failed_is_finished_by_the_receipt_retry() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let (workflow_run_id, node_run_id) = ("workflow-run-refused", "node-run-refused");
    let fixture = make_receipt_reconciliation_fixture_with_workflow_original(
        &relay_url,
        "rejection-node-write",
        workflow_run_id,
        node_run_id,
    )
    .await;
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let prompt_id = fixture.dispatch.prompt_id.clone();
    enable_room_agent_tools(&fixture.runtime);
    let fault = rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
        .expect("durable store should open");
    fault
        .execute_batch(
            "CREATE TRIGGER fail_node_failure BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
             BEGIN SELECT RAISE(FAIL, 'injected workflow node write failure'); END;",
        )
        .expect("fault trigger should install");
    // Whatever this run reports, the node's write failed: the retry below must finish the rest.
    let _ = fixture
        .runtime
        .settle_verified_remote_prompt_rejection(&fixture.dispatch, rejection())
        .await;
    let owned = &fixture.runtime.owned;
    assert!(
        owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some(),
        "the refusal whose node write failed keeps its record"
    );
    assert_ne!(
        owned
            .session_store
            .get_session(&session_id)
            .expect("home session should remain available")
            .workflow_run(workflow_run_id)
            .and_then(|run| run.node_runs().iter().find(|node| node.id() == node_run_id))
            .map(|node| node.status()),
        Some(crate::session::WorkflowNodeRunStatus::Failed),
        "a node whose failure was not written is not failed in memory either"
    );
    fault
        .execute_batch("DROP TRIGGER fail_node_failure;")
        .expect("fault trigger should drop");
    fixture
        .runtime
        .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
    wait_for_the_record_to_finish(&fixture.runtime, &session_id, &prompt_id).await;
    assert_rejection_finished(
        &fixture.runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        RefusedTurnEnd::NodeFailed(workflow_run_id, node_run_id),
    );
}

/// The retry's effects commit in separate writes; the record goes last.
// Row 1766: the person pressed Stop while the message was still being sent, and then it turned out
// that it never reached the worker. Stop already answered that: the turn ends stopped, no new
// card holds the queue, and the message behind it goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_message_that_never_started_lets_the_waiting_one_go() {
    use crate::durable_state::agent_lifecycle::ExecutionState;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = make_receipt_reconciliation_fixture(&relay_url, "stopped-unsent").await;
    let (session_id, agent_id) = (&fixture.session_id, &fixture.agent_id);
    let prompt_id = fixture.dispatch.prompt_id.clone();
    begin_working_task(&fixture.runtime, session_id, agent_id, &prompt_id);
    let owned = &fixture.runtime.owned;
    let session = owned
        .session_store
        .get_session(session_id)
        .expect("home session should exist");
    owned
        .prompt_state_owner
        .begin_cancelling_prompt_if_matches(&session, agent_id, Some(&prompt_id))
        .expect("Stop should reach the message being sent");

    fixture
        .runtime
        .settle_verified_remote_prompt_rejection(
            &fixture.dispatch,
            DaemonError::RemotePromptRejected {
                reason: crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
            },
        )
        .await
        .expect("the stopped turn should end");

    let limit = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let session = owned
            .session_store
            .get_session(session_id)
            .expect("home session should remain available");
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, agent_id);
        let task = owned
            .durable_state_store
            .agent_task(&prompt_id)
            .expect("the task should load")
            .expect("the stopped turn keeps its task");
        if task.state == ExecutionState::Cancelled
            && active.is_some_and(|prompt| prompt.id() == fixture.successor_prompt_id)
        {
            assert!(queued.is_empty(), "nothing else waits: {queued:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < limit,
            "Stop left the waiting message behind: task {:?} ({}), waiting {queued:?}",
            task.state,
            task.reason
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

async fn wait_for_the_record_to_finish(
    runtime: &KernelRuntimeState,
    session_id: &str,
    prompt_id: &str,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while runtime
        .owned
        .durable_state_store
        .pending_remote_prompt_settlement(session_id, prompt_id)
        .expect("settlement records should load")
        .is_some()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the receipt retry never finished the rejected dispatch"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn restarted_home_finishes_the_rejection(workflow_original: bool, stop_after_history: bool) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let suffix = format!("rejection-stop-{workflow_original}-{stop_after_history}");
    let (workflow_run_id, node_run_id) = ("workflow-run-rejected", "node-run-rejected");
    let fixture = if workflow_original {
        make_receipt_reconciliation_fixture_with_workflow_original(
            &relay_url,
            &suffix,
            workflow_run_id,
            node_run_id,
        )
        .await
    } else {
        make_receipt_reconciliation_fixture(&relay_url, &suffix).await
    };
    let config = fixture.app.lock().await.config().clone();
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let prompt_id = fixture.dispatch.prompt_id.clone();
    {
        let owned = &fixture.runtime.owned;
        if !workflow_original {
            begin_working_task(&fixture.runtime, &session_id, &agent_id, &prompt_id);
        }
        // The lease's binding and the workflow run are durable, as when they were made.
        let agent = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist");
        owned
            .durable_state_store
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                serde_json::json!({ "agent": &agent, "source": "remote_agent_bound" }),
            )
            .expect("the leased binding should persist");
        let session = owned
            .session_store
            .get_session(&session_id)
            .expect("home session should exist");
        owned
            .durable_state_store
            .append_event(
                "session.updated",
                Some(session_id.clone()),
                serde_json::json!({ "session": &session }),
            )
            .expect("the session should persist");
        // What the home writes for the refusal, up to where it stops.
        let error = rejection();
        let settled = owned
            .settle_remote_dispatch_if_current(&fixture.dispatch, Err(&error))
            .expect("the rejection should commit");
        let super::super::remote_prompt_owned_state::RemotePromptDispatchSettlement::Rejected(
            settlement,
        ) = settled
        else {
            panic!("the refusal ends the exact prompt");
        };
        if stop_after_history {
            owned
                .record_remote_dispatch_rejection_history(&settlement)
                .expect("the refusal's history should be written");
        }
    }
    drop(fixture);

    let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                Ok(app) => return app,
                Err(DaemonError::LocalTransport {
                    operation: "durable_state.acquire_owner",
                    ..
                }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                Err(error) => panic!("the home should restart: {error}"),
            }
        }
    })
    .await
    .expect("the stopped home's owners should exit");
    let restarted = Arc::new(Mutex::new(restarted));
    let runtime = owned_runtime_state(&restarted).await;
    enable_room_agent_tools(&runtime);
    let mut recovery = runtime.spawn_durable_restart_recovery();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let settled = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .expect("home history should load")
            .is_some();
        let pending = runtime
            .owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some();
        if settled && !pending {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the restarted home never finished the rejected dispatch (settled {settled}, record {pending})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    recovery.wait().await;
    // Allow any erroneously spawned remote queue promotion to run before asserting.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let end = if workflow_original {
        RefusedTurnEnd::NodeFailed(workflow_run_id, node_run_id)
    } else {
        // Row 865: the blocked task holds its agent's queue after restart just as it does
        // before; the idle-queue resume must not start the queued successor and supersede it.
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("home session should restore");
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(
            active.is_none(),
            "queued successor must not start while the refused turn's task is blocked"
        );
        assert_eq!(
            queued.len(),
            1,
            "queued successor must stay queued behind the blocked task after restart"
        );
        RefusedTurnEnd::TaskBlocked
    };
    assert_rejection_finished(&runtime, &session_id, &agent_id, &prompt_id, end);
}

/// How the refused turn's task or workflow node ends.
enum RefusedTurnEnd<'a> {
    /// Blocked once for the person.
    TaskBlocked,
    /// The workflow run's node failed once with the refusal.
    NodeFailed(&'a str, &'a str),
}

fn enable_room_agent_tools(runtime: &KernelRuntimeState) {
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
}

/// The person's turn has its working task, as a submitted turn does with Room agent tools.
fn begin_working_task(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) {
    enable_room_agent_tools(runtime);
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.to_string(),
            agent: agent_id.to_string(),
            prompt: prompt_id.to_string(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the turn's task should begin");
}

/// One failed turn with the refusal's reason, one error row, the turn's task or workflow node
/// ended as `end` says, and no record left.
fn assert_rejection_finished(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
    end: RefusedTurnEnd<'_>,
) {
    assert_rejection_finished_with_reason(runtime, session_id, agent_id, prompt_id, end, REASON);
}

fn assert_rejection_finished_with_reason(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
    end: RefusedTurnEnd<'_>,
    reason: &str,
) {
    let owned = &runtime.owned;
    let events = owned
        .operational_history_store
        .load_session_events_for_agent_sequence_range(session_id, agent_id, 0, i64::MAX as u64)
        .expect("home history should load");
    let settlements = events
        .iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(prompt_id)
                && event
                    .metadata
                    .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        })
        .collect::<Vec<_>>();
    assert_eq!(settlements.len(), 1, "one failed turn: {settlements:?}");
    let recorded_reason = settlements[0].metadata[crate::history::TURN_OUTCOME_METADATA_KEY]
        ["reason"]
        .as_str()
        .expect("the failed turn carries the refusal's reason");
    assert!(recorded_reason.contains(reason), "{recorded_reason}");
    let merge_key = format!("remote-dispatch-error:{prompt_id}");
    let errors = events
        .iter()
        .filter(|event| {
            event.metadata.get("merge_key").and_then(|key| key.as_str()) == Some(merge_key.as_str())
        })
        .count();
    assert_eq!(errors, 1, "one error row for the refusal");
    match end {
        RefusedTurnEnd::TaskBlocked => {
            let tasks = owned
                .durable_state_store
                .agent_tasks(Some(session_id), Some(agent_id))
                .expect("agent tasks should load")
                .into_iter()
                .filter(|task| task.prompt_id == prompt_id)
                .collect::<Vec<_>>();
            assert_eq!(tasks.len(), 1, "one task for the turn: {tasks:?}");
            // Begun at revision 1, blocked once at 2.
            assert_eq!(tasks[0].blocked_revision, 2, "blocked once: {:?}", tasks[0]);
            assert_eq!(
                tasks[0].state,
                crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
                "the refused turn blocks its task for the person: {:?}",
                tasks[0]
            );
            assert_eq!(tasks[0].revision, 2, "blocked once: {:?}", tasks[0]);
            assert!(tasks[0].reason.contains(reason), "{:?}", tasks[0]);
        }
        RefusedTurnEnd::NodeFailed(workflow_run_id, node_run_id) => {
            let session = owned
                .session_store
                .get_session(session_id)
                .expect("home session should restore");
            let run = session
                .workflow_run(workflow_run_id)
                .expect("the workflow run is kept");
            assert_eq!(
                run.node_runs()
                    .iter()
                    .find(|node| node.id() == node_run_id)
                    .map(|node| node.status()),
                Some(crate::session::WorkflowNodeRunStatus::Failed),
                "the refused turn fails its workflow node"
            );
            let failures = run
                .failure_events()
                .iter()
                .filter(|event| event.source_node_run_id() == node_run_id)
                .collect::<Vec<_>>();
            assert_eq!(failures.len(), 1, "the node fails once: {failures:?}");
            assert_eq!(
                failures[0].message(),
                rejection().to_string(),
                "the node fails with the refusal"
            );
        }
    }
    assert_eq!(
        owned
            .durable_state_store
            .pending_remote_prompt_settlement(session_id, prompt_id)
            .expect("settlement records should load"),
        None,
        "the finished rejection leaves no record"
    );
}
