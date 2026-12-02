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

// The home stops right after the write that removed the refused prompt: the restarted home
// records the failed turn once and blocks its task once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_stopped_after_committing_a_dispatch_rejection_blocks_its_task_once_after_restart() {
    restarted_home_finishes_the_rejection(false, false).await;
}

// The home stops after the refusal's history: the restart blocks the task without a second
// error row or failed turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_stopped_after_a_rejections_history_blocks_its_task_without_a_second_failed_turn() {
    restarted_home_finishes_the_rejection(false, true).await;
}

// The same stop for a workflow node's turn: its node fails once with the refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_turn_whose_home_stopped_after_its_rejection_fails_its_node_after_restart() {
    restarted_home_finishes_the_rejection(true, false).await;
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
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while !task_blocked(&fixture.runtime, &session_id, &agent_id, &prompt_id) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the receipt retry never finished the rejected dispatch"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_rejection_finished(&fixture.runtime, &session_id, &agent_id, &prompt_id, None);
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
    let _recovery = runtime.spawn_durable_restart_recovery();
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
    assert_rejection_finished(
        &runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        workflow_original.then_some((workflow_run_id, node_run_id)),
    );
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

fn task_blocked(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) -> bool {
    runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session_id), Some(agent_id))
        .expect("agent tasks should load")
        .iter()
        .any(|task| {
            task.prompt_id == prompt_id
                && task.state == crate::durable_state::agent_lifecycle::ExecutionState::Blocked
        })
}

/// One failed turn with the refusal's reason, one error row, the person's task blocked once (or
/// the workflow node failed once), and no record left.
fn assert_rejection_finished(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
    workflow: Option<(&str, &str)>,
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
    assert!(recorded_reason.contains(REASON), "{recorded_reason}");
    let merge_key = format!("remote-dispatch-error:{prompt_id}");
    let errors = events
        .iter()
        .filter(|event| {
            event.metadata.get("merge_key").and_then(|key| key.as_str()) == Some(merge_key.as_str())
        })
        .count();
    assert_eq!(errors, 1, "one error row for the refusal");
    match workflow {
        None => {
            let tasks = owned
                .durable_state_store
                .agent_tasks(Some(session_id), Some(agent_id))
                .expect("agent tasks should load")
                .into_iter()
                .filter(|task| task.prompt_id == prompt_id)
                .collect::<Vec<_>>();
            assert_eq!(tasks.len(), 1, "one task for the turn: {tasks:?}");
            assert_eq!(
                tasks[0].state,
                crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
                "the refused turn blocks its task for the person: {:?}",
                tasks[0]
            );
            // Begun at revision 1, blocked once at 2.
            assert_eq!(tasks[0].revision, 2, "blocked once: {:?}", tasks[0]);
            assert!(tasks[0].reason.contains(REASON), "{:?}", tasks[0]);
        }
        Some((workflow_run_id, node_run_id)) => {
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
            assert_eq!(
                run.failure_events()
                    .iter()
                    .filter(|event| event.source_node_run_id() == node_run_id)
                    .count(),
                1,
                "the node fails once: {:?}",
                run.failure_events()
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
