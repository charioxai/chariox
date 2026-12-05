use super::*;
use std::sync::{Arc, Barrier};
use tokio::sync::Mutex;
mod archive_delete;
#[path = "dispatch_recovery_tests.rs"]
mod dispatch_recovery_tests;
#[path = "pump_integration_tests.rs"]
mod pump_integration_tests;

#[test]
fn concurrent_owned_workflow_launches_preserve_single_run_admission() {
    // The admission race is timing dependent, so repeat the scenario several
    // times within a single test run. The pre-fix behavior misattributes the
    // Started outcome (reporting 0 Started / 32 Enqueued) on a large fraction of
    // iterations, so repetition makes a regression fail deterministically here.
    const SCENARIO_REPEATS: usize = 24;
    for iteration in 0..SCENARIO_REPEATS {
        run_single_run_admission_scenario(iteration);
    }
}

#[tokio::test]
async fn invoke_append_failure_rolls_back_before_snapshot_and_retries_once() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    runtime
        .owned
        .session_store
        .write()
        .update_workflow_prompt_queue(
            &session_id,
            &workflow_id,
            "default",
            None,
            None,
            Some(false),
        )
        .expect("default queue should disable for deterministic queued admission");
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "invoke_failure_test_queue_disabled")
        .expect("disabled queue baseline should persist");
    let state_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(state_path)
        .expect("durable database should open for invoke failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_workflow_invoke_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected workflow invoke append failure');
             END;",
        )
        .expect("invoke append failure trigger should install");
    let request = crate::local::InvokeWorkflowEndpointRequest {
        session_id: session_id.clone(),
        workflow_ref: workflow_id.clone(),
        endpoint_ref: endpoint_id,
        prompt: Some("admit exactly once".to_string()),
        queue_ref: Some("default".to_string()),
        publication_invocation: None,
    };

    let (failed, projected) = runtime
        .execute_workflow_invoke_endpoint_request(
            request.clone(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
        )
        .await;
    assert!(failed
        .expect_err("failed durable append should reject invoke admission")
        .to_string()
        .contains("injected workflow invoke append failure"));
    assert!(
        projected.is_none(),
        "failed invoke admission must not return a projection snapshot"
    );
    let rolled_back = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("rolled-back session should remain available");
    assert!(rolled_back.workflow_queued_prompts().is_empty());
    assert!(rolled_back.workflow_runs().is_empty());

    // A later unrelated snapshot must not reveal the rejected prompt or a phantom run.
    let unrelated_snapshot = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("unrelated session snapshot should remain available");
    assert!(unrelated_snapshot.workflow_queued_prompts().is_empty());
    assert!(unrelated_snapshot.workflow_runs().is_empty());

    connection
        .execute_batch("DROP TRIGGER fail_workflow_invoke_append;")
        .expect("invoke append failure trigger should be removed");
    let (retried, projected) = runtime
        .execute_workflow_invoke_endpoint_request(
            request,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
        )
        .await;
    let queued_prompt_id = match retried.expect("invoke retry should succeed") {
        crate::local::LocalDaemonResponse::WorkflowPromptEnqueued { queued_prompt, .. } => {
            queued_prompt.id().to_string()
        }
        other => panic!("unexpected invoke retry response: {other:?}"),
    };
    let projected = projected.expect("successful retry should return a projection snapshot");
    assert_eq!(projected.workflow_queued_prompts().len(), 1);
    assert_eq!(
        projected.workflow_queued_prompts()[0].id(),
        queued_prompt_id
    );
    assert!(projected.workflow_runs().is_empty());

    let owner_id = projected.host_daemon_id().to_string();
    let durable_hot_state = runtime
        .owned
        .durable_state_store
        .load_workflow_hot_states(&owner_id)
        .expect("durable workflow hot state should load")
        .into_iter()
        .find_map(|(candidate_session_id, state)| {
            (candidate_session_id == session_id).then_some(state)
        })
        .expect("retried session should have durable workflow hot state");
    assert_eq!(durable_hot_state.workflow_queued_prompts.len(), 1);
    assert_eq!(
        durable_hot_state.workflow_queued_prompts[0].id(),
        queued_prompt_id
    );
    let durable_runs = runtime
        .owned
        .durable_state_store
        .list_workflow_runs_page(&owner_id, &session_id, Some(&workflow_id), None, 10)
        .expect("durable workflow runs should load");
    assert!(durable_runs.workflow_runs.is_empty());
}

#[test]
fn scheduled_watchdog_append_failure_rolls_back_before_snapshot_and_retries_once() {
    scheduled_watchdog_append_failure_scenario(false);
}

#[test]
fn mp11_busy_schedule_append_failure_rolls_back_owner_and_queue() {
    scheduled_watchdog_append_failure_scenario(true);
}

fn scheduled_watchdog_append_failure_scenario(entry_busy: bool) {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    runtime
        .owned
        .session_store
        .write()
        .update_workflow_prompt_queue(
            &session_id,
            &workflow_id,
            "default",
            None,
            None,
            Some(false),
        )
        .expect("default queue should disable for deterministic scheduled admission");
    let watchdog = runtime
        .owned
        .session_store
        .write()
        .create_workflow_watchdog(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("default"),
            1,
            "scheduled exactly once".to_string(),
            crate::session::WorkflowWatchdogPolicy::Queue,
            None,
        )
        .expect("scheduled watchdog should be created");
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "watchdog_failure_test_baseline")
        .expect("watchdog baseline should persist");

    if entry_busy {
        runtime
            .owned
            .session_store
            .write()
            .invoke_workflow_endpoint(
                &session_id,
                &workflow_id,
                &endpoint_id,
                Some("busy entry".into()),
            )
            .unwrap();
        runtime
            .owned
            .persist_workflow_runtime_session(&session_id, "busy_entry_baseline")
            .unwrap();
    }
    let state_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(state_path)
        .expect("durable database should open for watchdog failure injection");
    connection
        .execute_batch(
            r#"CREATE TRIGGER fail_workflow_watchdog_admission_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
               AND instr(
                   NEW.payload_json,
                   '"reason":"workflow_watchdog_prompt_enqueued"'
               ) > 0
             BEGIN
               SELECT RAISE(FAIL, 'injected workflow watchdog admission append failure');
             END;"#,
        )
        .expect("watchdog admission append failure trigger should install");

    let failed_dispatches = runtime
        .owned
        .workflow_collect_due_watchdog_dispatches(watchdog.next_run_at_ms());
    assert!(failed_dispatches.is_empty());
    let rolled_back = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("rolled-back session should remain available");
    assert!(rolled_back.workflow_queued_prompts().is_empty());
    let owner_records: i64 = connection.query_row(
        "SELECT COUNT(*) FROM durable_state_metadata WHERE metadata_key LIKE '%workflow.user_invocation%'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(
        owner_records, 0,
        "MP-11: failed admission also rolls back its owner record"
    );
    assert_eq!(rolled_back.workflow_runs().len(), usize::from(entry_busy));
    assert!(
        !rolled_back
            .workflow_prompt_queues()
            .iter()
            .find(|queue| queue.alias() == "default")
            .expect("unrelated default queue configuration should remain available")
            .enabled(),
        "admission rollback must preserve unrelated session state"
    );
    let failed_watchdog = rolled_back
        .workflow_watchdogs()
        .iter()
        .find(|candidate| candidate.id() == watchdog.id())
        .expect("failed watchdog should remain available");
    assert_eq!(failed_watchdog.last_status(), Some("invoke_failed"));
    let retry_at_ms = failed_watchdog.next_run_at_ms();

    // A later unrelated projection must not reveal the rejected scheduled prompt.
    let unrelated_snapshot = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("unrelated session snapshot should remain available");
    assert!(unrelated_snapshot.workflow_queued_prompts().is_empty());
    assert_eq!(
        unrelated_snapshot.workflow_runs().len(),
        usize::from(entry_busy)
    );

    connection
        .execute_batch("DROP TRIGGER fail_workflow_watchdog_admission_append;")
        .expect("watchdog admission append failure trigger should be removed");
    let retried_dispatches = runtime
        .owned
        .workflow_collect_due_watchdog_dispatches(retry_at_ms);
    assert!(retried_dispatches.is_empty());
    let retried = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("retried session should remain available");
    // Retry may reconcile the synthetic busy run, which has no provider.
    // The disabled queue must not create a new scheduled run.
    assert!(retried
        .workflow_runs()
        .iter()
        .all(|run| run.queue_item_id().is_none()));
    assert_eq!(retried.workflow_queued_prompts().len(), 1);
    assert!(!retried
        .workflow_prompt_queues()
        .iter()
        .find(|queue| queue.alias() == "default")
        .expect("default queue configuration should remain available after retry")
        .enabled());
    let queued_prompt = &retried.workflow_queued_prompts()[0];
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .workflow_invocation_owner(retried.host_daemon_id(), &session_id, queued_prompt.id(),)
            .unwrap(),
        Some(crate::session::DEFAULT_LOCAL_USER_ID.into())
    );
    assert_eq!(queued_prompt.watchdog_id(), Some(watchdog.id()));
    assert_eq!(queued_prompt.prompt(), Some("scheduled exactly once"));
    let retried_watchdog = retried
        .workflow_watchdogs()
        .iter()
        .find(|candidate| candidate.id() == watchdog.id())
        .expect("retried watchdog should remain available");
    assert!(retried_watchdog.pending_run());
    assert_eq!(retried_watchdog.last_status(), Some("queued_running"));

    let owner_id = retried.host_daemon_id().to_string();
    let durable_hot_state = runtime
        .owned
        .durable_state_store
        .load_workflow_hot_states(&owner_id)
        .expect("durable workflow hot state should load")
        .into_iter()
        .find_map(|(candidate_session_id, state)| {
            (candidate_session_id == session_id).then_some(state)
        })
        .expect("retried session should have durable workflow hot state");
    assert_eq!(durable_hot_state.workflow_queued_prompts.len(), 1);
    assert_eq!(
        durable_hot_state.workflow_queued_prompts[0].watchdog_id(),
        Some(watchdog.id())
    );
    let durable_watchdog = durable_hot_state
        .workflow_schedules
        .iter()
        .find(|candidate| candidate.id() == watchdog.id())
        .expect("durable watchdog should remain available");
    assert!(durable_watchdog.pending_run());
    assert_eq!(durable_watchdog.last_status(), Some("queued_running"));
}

#[test]
fn requested_queue_promotion_append_failure_rolls_back_and_retries_once() {
    assert_workflow_queue_promotion_append_failure_is_retryable(true);
}

#[test]
fn automatic_queue_promotion_append_failure_rolls_back_and_retries_once() {
    assert_workflow_queue_promotion_append_failure_is_retryable(false);
}

fn assert_workflow_queue_promotion_append_failure_is_retryable(requested: bool) {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    runtime
        .ensure_managed_activity_tracking("workflow-queue-promotion-durability")
        .expect("activity tracking should activate before creating queued work");
    let held_queue = runtime
        .owned
        .session_store
        .write()
        .create_workflow_prompt_queue(&session_id, &workflow_id, "held".to_string(), -10)
        .expect("held queue should create");
    runtime
        .owned
        .session_store
        .write()
        .update_workflow_prompt_queue(
            &session_id,
            &workflow_id,
            held_queue.id(),
            None,
            None,
            Some(false),
        )
        .expect("held queue should disable");
    let promoted = runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("promote exactly once".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("dispatchable prompt should enqueue");
    let unrelated = runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("remain held".to_string()),
            Some(held_queue.id()),
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("unrelated held prompt should enqueue");
    runtime
        .owned
        .workflow_ensure_dispatchable_runtime_instance(&session_id)
        .expect("primary runtime instance should provision");
    let before = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("baseline should project");
    let queue_start_event_count_before = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("workflow.runtime.updated")
        .unwrap()
        .iter()
        .filter(|event| event.payload["reason"] == "workflow_queue_run_created")
        .count();
    let activity_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    // Queue promotion persists through the durable queue-start commit, whose
    // workflow runtime event carries this reason.
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for promotion failure injection");
    connection
        .execute_batch(
            r#"CREATE TRIGGER fail_workflow_queue_promotion_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
               AND instr(
                   NEW.payload_json,
                   '"reason":"workflow_queue_run_created"'
               ) > 0
             BEGIN
               SELECT RAISE(FAIL, 'injected workflow queue promotion append failure');
             END;"#,
        )
        .expect("promotion append failure trigger should install");

    if requested {
        let error = runtime
            .owned
            .workflow_start_next_queued_prompt_for_response(&session_id)
            .err()
            .expect("failed append must reject requested promotion");
        assert!(
            error
                .to_string()
                .contains("injected workflow queue promotion append failure"),
            "{error}"
        );
    } else {
        let dispatches = runtime
            .owned
            .workflow_maybe_start_next_queued_prompt(&session_id);
        assert!(
            dispatches.is_empty(),
            "failed automatic promotion must not dispatch work"
        );
    }
    let rolled_back = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("rolled-back session should remain available");
    assert_eq!(
        rolled_back.workflow_queued_prompts(),
        before.workflow_queued_prompts(),
        "rejected promotion must restore both queued prompts"
    );
    assert!(rolled_back.workflow_runs().is_empty());
    assert_eq!(
        runtime.managed_activity_change_sequence(),
        activity_sequence
    );
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    let later = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("later snapshot should remain available");
    assert_eq!(
        later.workflow_queued_prompts(),
        before.workflow_queued_prompts()
    );
    assert!(later.workflow_runs().is_empty());
    assert_eq!(
        runtime.managed_activity_change_sequence(),
        activity_sequence
    );
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );

    connection
        .execute_batch("DROP TRIGGER fail_workflow_queue_promotion_append;")
        .expect("promotion append failure trigger should be removed");
    if requested {
        let (outcome, _) = runtime
            .owned
            .workflow_start_next_queued_prompt_for_response(&session_id)
            .expect("requested promotion retry should succeed");
        let outcome = outcome.expect("retry should own one promoted run");
        let workflow_run = match outcome {
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
                panic!("ungated fixture unexpectedly produced a gate entry")
            }
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
                workflow_run, ..
            } => workflow_run,
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. } => {
                panic!("retry must report the promoted prompt's run")
            }
        };
        assert_eq!(workflow_run.queue_item_id(), Some(promoted.id()));
    } else {
        let _ = runtime
            .owned
            .workflow_maybe_start_next_queued_prompt(&session_id);
    }
    let retried = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("retried session should remain available");
    assert_eq!(retried.workflow_runs().len(), 1);
    assert_eq!(
        retried.workflow_runs()[0].queue_item_id(),
        Some(promoted.id())
    );
    assert_eq!(
        retried
            .workflow_queued_prompts()
            .iter()
            .map(|prompt| prompt.id())
            .collect::<Vec<_>>(),
        vec![unrelated.id()],
        "retry must leave unrelated disabled work queued"
    );
    assert!(
        !retried
            .workflow_prompt_queues()
            .iter()
            .find(|queue| queue.id() == held_queue.id())
            .expect("held queue should remain available")
            .enabled(),
        "queue promotion must preserve disabled-queue policy"
    );
    let events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("workflow.runtime.updated")
        .expect("workflow runtime events should load");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.payload["reason"] == "workflow_queue_run_created")
            .count(),
        queue_start_event_count_before + 1,
        "retry must durably promote exactly one prompt"
    );
    let owner_id = retried.host_daemon_id().to_string();
    let durable_hot_state = runtime
        .owned
        .durable_state_store
        .load_workflow_hot_states(&owner_id)
        .expect("durable workflow hot state should load")
        .into_iter()
        .find_map(|(candidate_session_id, state)| {
            (candidate_session_id == session_id).then_some(state)
        })
        .expect("retried session should have durable workflow hot state");
    assert_eq!(
        durable_hot_state
            .workflow_queued_prompts
            .iter()
            .map(|prompt| prompt.id())
            .collect::<Vec<_>>(),
        vec![unrelated.id()]
    );
    let durable_runs = runtime
        .owned
        .durable_state_store
        .list_workflow_runs_page(&owner_id, &session_id, Some(&workflow_id), None, 10)
        .expect("durable workflow runs should load");
    assert_eq!(durable_runs.workflow_runs.len(), 1);
    assert_eq!(
        durable_runs.workflow_runs[0].queue_item_id(),
        Some(promoted.id())
    );
}

#[test]
fn meta_queue_promotion_append_failure_rolls_back_and_retries_once() {
    let (runtime, session_id, _workflow_id, _endpoint_id, _test_root) =
        runtime_with_idle_workflow();
    runtime
        .ensure_managed_activity_tracking("meta-queue-promotion-durability")
        .expect("activity tracking should activate before creating queued work");
    let metaagent_id = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() == Some("owned-workflow-agent"))
        .expect("queued Meta target should exist")
        .id()
        .to_string();
    let promoted = runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            &metaagent_id,
            "meta-attachment",
            "promote Meta task",
            Vec::new(),
        )
        .expect("first Meta task should enqueue");
    let unrelated = runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            &metaagent_id,
            "meta-attachment",
            "remain queued",
            Vec::new(),
        )
        .expect("unrelated Meta task should enqueue");
    let before = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("baseline should project");
    let activity_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for Meta promotion failure injection");
    connection
        .execute_batch(
            r#"CREATE TRIGGER fail_meta_queue_promotion_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.updated'
               AND instr(
                   NEW.payload_json,
                   '"reason":"metaagent_queued_task_promoted"'
               ) > 0
             BEGIN
               SELECT RAISE(FAIL, 'injected Meta queue promotion append failure');
             END;"#,
        )
        .expect("Meta promotion append failure trigger should install");

    let failed = runtime
        .owned
        .workflow_maybe_start_next_queued_prompt(&session_id);
    assert!(failed.is_empty());
    let rolled_back = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("rolled-back session should remain available");
    assert_eq!(
        rolled_back.queued_metaagent_tasks(),
        before.queued_metaagent_tasks(),
        "rejected promotion must restore all queued Meta work"
    );
    assert_eq!(
        runtime.managed_activity_change_sequence(),
        activity_sequence
    );
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    let later = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("later snapshot should remain available");
    assert_eq!(
        later.queued_metaagent_tasks(),
        before.queued_metaagent_tasks()
    );
    assert_eq!(
        runtime.managed_activity_change_sequence(),
        activity_sequence
    );
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );

    connection
        .execute_batch("DROP TRIGGER fail_meta_queue_promotion_append;")
        .expect("Meta promotion append failure trigger should be removed");
    let retried_dispatches = runtime
        .owned
        .workflow_maybe_start_next_queued_prompt(&session_id);
    assert_eq!(retried_dispatches.starting_metaagent_tasks.len(), 1);
    assert_eq!(retried_dispatches.starting_metaagent_tasks[0], promoted);
    let retried = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("retried session should remain available");
    assert_eq!(
        retried.queued_metaagent_tasks().iter().collect::<Vec<_>>(),
        vec![&unrelated],
        "retry must leave unrelated Meta work queued"
    );
    let events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.updated")
        .expect("session events should load");
    let promoted_events = events
        .iter()
        .filter(|event| event.payload["reason"] == "metaagent_queued_task_promoted")
        .collect::<Vec<_>>();
    assert_eq!(
        promoted_events.len(),
        1,
        "retry must durably promote exactly one Meta task"
    );
    let durable_queue = promoted_events[0].payload["session"]["queued_metaagent_tasks"]
        .as_array()
        .expect("durable session should contain the remaining Meta queue");
    assert_eq!(durable_queue.len(), 1);
    assert_eq!(durable_queue[0]["id"].as_str(), Some(unrelated.id()));
}

fn run_single_run_admission_scenario(iteration: usize) {
    const INVOCATION_COUNT: usize = 32;

    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let barrier = Arc::new(Barrier::new(INVOCATION_COUNT));
    let mut handles = Vec::with_capacity(INVOCATION_COUNT);
    for index in 0..INVOCATION_COUNT {
        let runtime = runtime.clone();
        let barrier = Arc::clone(&barrier);
        let session_id = session_id.clone();
        let workflow_id = workflow_id.clone();
        let endpoint_id = endpoint_id.clone();
        handles.push(
            std::thread::Builder::new()
                .name(format!("owned-workflow-launch-{iteration}-{index}"))
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    barrier.wait();
                    runtime.owned.workflow_enqueue_prompt_and_maybe_start(
                        &session_id,
                        &workflow_id,
                        &endpoint_id,
                        Some(format!("concurrent owned invocation {index}")),
                        None,
                        None,
                    )
                })
                .expect("owned workflow launch thread should spawn"),
        );
    }

    let outcomes = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        })
        .collect::<Vec<_>>();
    let errors = outcomes
        .iter()
        .filter_map(|outcome| outcome.as_ref().err().map(ToString::to_string))
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "iteration {iteration}: concurrent invokes failed: {errors:?}"
    );
    let started = outcomes
        .iter()
        .filter(|outcome| {
            matches!(
                outcome,
                Ok((
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { .. },
                    _
                ))
            )
        })
        .count();
    let enqueued = outcomes
        .iter()
        .filter(|outcome| {
            matches!(
                outcome,
                Ok((
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. },
                    _
                ))
            )
        })
        .count();
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let active_runs = session
        .workflow_runs()
        .iter()
        .filter(|workflow_run| {
            matches!(
                workflow_run.status(),
                crate::session::WorkflowRunStatus::Created
                    | crate::session::WorkflowRunStatus::Running
                    | crate::session::WorkflowRunStatus::Waiting
            )
        })
        .count();
    assert_eq!(
        started, 1,
        "iteration {iteration}: exactly one concurrent invoke should report Started \
         (started={started}, enqueued={enqueued}, active_runs={active_runs})"
    );
    assert_eq!(
        enqueued,
        INVOCATION_COUNT - 1,
        "iteration {iteration}: the losing invocations should report Enqueued"
    );
    assert_eq!(
        active_runs, 1,
        "iteration {iteration}: concurrent admission created extra runs"
    );
    assert_eq!(
        session.workflow_queued_prompts().len(),
        INVOCATION_COUNT - 1,
        "iteration {iteration}: exactly one prompt should be admitted"
    );
}

#[test]
fn owned_launch_reports_started_when_prompt_admitted_by_concurrent_dispatch() {
    // Deterministically model the losing invocation: its prompt is enqueued and
    // then admitted into the single primary run by a *different* invocation's
    // dispatch loop before it runs its own. The owning invocation must still be
    // able to recover the Started attribution for its prompt instead of a
    // spurious Enqueued.
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let queued = runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("owning invocation".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("prompt should enqueue");

    // A concurrent invocation's dispatch loop admits the oldest queued prompt.
    let (claimed_outcome, _dispatches) = runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session_id)
        .expect("dispatch should succeed");
    let claimed_outcome =
        claimed_outcome.expect("the idle primary instance should admit exactly one run");
    let started_run = match claimed_outcome {
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
            panic!("ungated fixture unexpectedly produced a gate entry")
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { workflow_run, .. } => {
            workflow_run
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. } => {
            panic!("the admitted prompt should start")
        }
    };
    assert_eq!(started_run.queue_item_id(), Some(queued.id()));

    // The owning invocation recovers its Started run rather than mis-reporting.
    let recovered = runtime
        .owned
        .workflow_started_run_for_queued_prompt(&session_id, queued.id())
        .expect("started-run lookup should succeed")
        .expect("the owning invocation must observe its admitted run");
    assert_eq!(recovered.id(), started_run.id());
    assert_eq!(recovered.queue_item_id(), Some(queued.id()));

    runtime
        .owned
        .session_store
        .write()
        .cancel_workflow_run(&session_id, started_run.id())
        .expect("the admitted run should become terminal");
    assert!(runtime
        .owned
        .workflow_started_run_for_queued_prompt(&session_id, queued.id())
        .expect("terminal-run lookup should succeed")
        .is_none());

    // A prompt that was never admitted has no Started run.
    assert!(runtime
        .owned
        .workflow_started_run_for_queued_prompt(&session_id, "workflow-queued-prompt-missing")
        .expect("started-run lookup should succeed")
        .is_none());
}

#[test]
fn owned_launch_response_tracks_requested_prompt_when_older_prompt_starts() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let older_prompt = runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("older queued invocation".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("older prompt should be queued");

    let (outcome, _dispatches) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("new requested invocation".to_string()),
            None,
            None,
        )
        .expect("new prompt should advance the older queued work");
    let requested_prompt = match outcome {
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
            panic!("ungated fixture unexpectedly produced a gate entry")
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { queued_prompt, .. } => {
            queued_prompt
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { .. } => {
            panic!("new invocation must not report the older prompt's run as its own")
        }
    };
    assert_ne!(requested_prompt.id(), older_prompt.id());
    assert_eq!(requested_prompt.prompt(), Some("new requested invocation"));
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    assert_eq!(session.workflow_runs().len(), 1);
    assert_eq!(
        session.workflow_runs()[0].invocation_prompt(),
        Some("older queued invocation")
    );
    assert_eq!(
        session
            .workflow_queued_prompts()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        vec![*requested_prompt]
    );
}

fn runtime_with_idle_workflow() -> (KernelRuntimeState, String, String, String, TestRoot) {
    // App automation targets are authorized for the session owner.
    runtime_with_idle_workflow_owned_by("alice")
}

fn runtime_with_idle_workflow_owned_by(
    room_owner: &str,
) -> (KernelRuntimeState, String, String, String, TestRoot) {
    let test_root = TestRoot(crate::test_support::test_workspace_root().join(format!(
        "chariox-owned-workflow-admission-{}-{}-{:032x}",
        std::process::id(),
        crate::session::unix_epoch_ms(),
        rand::random::<u128>()
    )));
    std::fs::create_dir_all(&test_root.0).expect("workflow test root should be created");
    let test_root_path = test_root.0.to_string_lossy().to_string();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(test_root.0.join("state.db").display().to_string());
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(&test_root_path, &test_root_path)
                .with_owner_user_id(room_owner),
        )
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("owned-workflow-agent"),
        )
        .expect("workflow agent should be created");
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("owned-workflow".to_string()))
        .expect("workflow should be created");
    app.sessions_mut()
        .set_workflow_flush_agent_context_before_run(session.id(), workflow.id(), true)
        .expect("workflow should require fresh provider context");
    app.agents_mut()
        .set_agent_provider_resume_state(
            agent.id(),
            crate::provider::ProviderResumeState::from_external_provider_session(
                "opencode",
                "stale-opencode-session",
            ),
        )
        .expect("agent should retain a stale provider session for the drill");
    let node = app
        .sessions_mut()
        .add_workflow_node_owned(
            session.id(),
            workflow.id(),
            agent.id(),
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            "Owned workflow node".to_string(),
        )
        .expect("workflow node should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should be created");

    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "workflow-test-idle",
    )
    .with_agent_id(agent.id());
    let mut provider_run = crate::provider::RuntimeProviderRun::new(
        "owned-workflow-provider",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "owned-workflow-provider".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("owned-workflow-provider".to_string()),
        },
    );
    provider_run.mark_running();
    app.providers_mut()
        .insert_run_for_test(provider_run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
        .expect("provider run should become active");
    app.update_provider_run_projection(provider_run);

    let session_id = session.id().to_string();
    let workflow_id = workflow.id().to_string();
    let endpoint_id = endpoint.id().to_string();
    (
        runtime_state_from_app(app),
        session_id,
        workflow_id,
        endpoint_id,
        test_root,
    )
}

#[test]
fn owned_workflow_launch_retires_idle_ordinary_provider_without_flushing_context() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    runtime
        .owned
        .session_store
        .write()
        .set_workflow_flush_agent_context_before_run(&session_id, &workflow_id, false)
        .expect("workflow should preserve provider context");
    let old_run_id = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should resolve")
        .active_provider_run_id()
        .expect("idle ordinary provider should exist")
        .to_string();
    let old_run = runtime
        .owned
        .provider_store
        .get_run(&old_run_id)
        .expect("ordinary provider should resolve");
    runtime
        .owned
        .agent_store
        .update_agent_profile(
            old_run
                .agent_instance_id()
                .expect("run should name its agent"),
            None,
            Some(old_run.model().to_string()),
            None,
        )
        .expect("agent and ordinary provider should use the same profile");

    let (_, dispatches) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("preserve context while enabling workflow tools".to_string()),
            None,
            None,
        )
        .expect("workflow should launch");

    assert_eq!(dispatches.starting_provider_runs.len(), 1);
    assert_eq!(
        dispatches.provider_run_retirements,
        std::collections::BTreeMap::from([(
            dispatches.starting_provider_runs[0].clone(),
            vec![old_run_id],
        )])
    );
    let replacement = runtime
        .owned
        .provider_store
        .get_run(&dispatches.starting_provider_runs[0])
        .expect("workflow provider should exist");
    assert!(!replacement.resume_state().is_empty());
    assert!(replacement.workflow_tools_enabled());
}

#[test]
fn owned_workflow_launch_retires_idle_provider_and_suppresses_resume_state() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let old_provider_run_id = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should resolve")
        .active_provider_run_id()
        .expect("idle provider should be active")
        .to_string();

    let (outcome, dispatches) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("fresh workflow invocation".to_string()),
            None,
            None,
        )
        .expect("workflow should launch");

    assert_eq!(dispatches.starting_provider_runs.len(), 1);
    assert_eq!(
        dispatches.provider_run_retirements,
        std::collections::BTreeMap::from([(
            dispatches.starting_provider_runs[0].clone(),
            vec![old_provider_run_id],
        )])
    );
    let new_provider_run = runtime
        .owned
        .provider_store
        .get_run(&dispatches.starting_provider_runs[0])
        .expect("fresh provider run should resolve");
    assert!(new_provider_run.resume_state().is_empty());
    assert!(new_provider_run.workflow_tools_enabled());

    let workflow_run = match outcome {
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
            panic!("ungated fixture unexpectedly produced a gate entry")
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { workflow_run, .. } => {
            workflow_run
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. } => {
            panic!("idle workflow invocation should start")
        }
    };
    let agent_id = workflow_run.node_runs()[0].agent_id();
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should resolve");
    let queued_prompt = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, agent_id)
        .1
        .front()
        .cloned()
        .expect("workflow prompt should wait for the starting provider");
    assert!(!runtime
        .owned
        .workflow_prompt_requires_fresh_provider_context(&session_id, agent_id, &queued_prompt)
        .expect("freshness check should succeed"));
}

#[test]
fn failed_owned_queue_launch_releases_its_workspace_claim() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let source = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() == Some("owned-workflow-agent"))
        .expect("workflow agent should resolve");
    runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("fail before provider dispatch".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("workflow prompt should enqueue");
    runtime
        .owned
        .workflow_ensure_dispatchable_runtime_instance(&session_id)
        .expect("idle workflow instance should be dispatchable");
    let (queued_prompt, workflow_run, workflow, endpoint) = runtime
        .owned
        .session_store
        .write()
        .dequeue_next_workflow_prompt_and_create_run(&session_id)
        .expect("queued prompt should be claimable")
        .expect("queued prompt should create a workflow run");
    let node_run = workflow_run
        .node_runs()
        .first()
        .expect("workflow run should retain its entry node");
    let claim_id =
        runtime
            .owned
            .workflow_dispatch_claim_id(&session_id, workflow_run.id(), node_run.id());
    runtime
        .owned
        .acquire_workflow_node_workspace_claim(
            &session_id,
            &claim_id,
            source.id(),
            workflow_run.id(),
            node_run.id(),
        )
        .expect("the launch should own its workspace claim");

    let source_worktree = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("source session should retain its worktree")
        .worktree_id()
        .to_string();
    let blocked_agent = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(source.clone(), &session_id, &source_worktree);
    let blocked_workflow = runtime
        .owned
        .session_store
        .write()
        .create_workflow(&session_id, Some("blocked-after-failed-launch".to_string()))
        .expect("blocked workflow should be created");
    runtime
        .owned
        .session_store
        .write()
        .set_workflow_flush_agent_context_before_run(&session_id, blocked_workflow.id(), false)
        .expect("blocked workflow should keep provider context");
    let blocked_node = runtime
        .owned
        .session_store
        .write()
        .add_workflow_node_owned(
            &session_id,
            blocked_workflow.id(),
            blocked_agent.id(),
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            "Blocked workflow node".to_string(),
        )
        .expect("blocked workflow node should be created");
    let blocked_endpoint = runtime
        .owned
        .session_store
        .write()
        .create_workflow_endpoint(
            &session_id,
            blocked_workflow.id(),
            blocked_node.id(),
            Some("entry".to_string()),
        )
        .expect("blocked workflow endpoint should be created");
    let (blocked_outcome, _) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session_id,
            blocked_workflow.id(),
            blocked_endpoint.id(),
            Some("wait for the failed launch claim".to_string()),
            None,
            None,
        )
        .expect("blocked workflow invocation should be admitted");
    let blocked_run = match blocked_outcome {
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
            panic!("ungated fixture unexpectedly produced a gate entry")
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { workflow_run, .. } => {
            workflow_run
        }
        crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. } => {
            panic!("independent workflow should create a run before blocking on the claim")
        }
    };
    let blocked_node_run_id = blocked_run.node_runs()[0].id().to_string();
    assert_eq!(
        blocked_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim,
    );

    runtime
        .owned
        .destroy_agent(source.id(), crate::session::DEFAULT_LOCAL_USER_ID)
        .expect("test should remove the node agent after claim acquisition");

    let mut failure_dispatches = WorkflowPromptDispatches::default();
    let failed_launch = runtime.owned.workflow_schedule_queued_prompt_run(
        &session_id,
        queued_prompt,
        workflow_run,
        workflow,
        endpoint,
        &mut failure_dispatches,
    );
    assert!(
        failed_launch.is_err(),
        "missing node agent should fail the queued launch"
    );

    assert!(
        !runtime.owned.prompt_workspace_claims.contains(&claim_id),
        "failed queue launch must not retain its workspace claim"
    );
    assert!(
        !failure_dispatches.is_empty(),
        "claim release must return the blocked workflow's retry dispatch"
    );
    let retried_run = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_run_ref(&session_id, blocked_run.id())
        .expect("retried workflow run should resolve");
    assert_ne!(
        retried_run
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == blocked_node_run_id)
            .expect("retried node should resolve")
            .status(),
        crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim,
        "failed queue launch must immediately retry a node blocked on its released claim"
    );
}

#[test]
fn runtime_cleanup_removes_unreferenced_hidden_agents_and_worktrees() {
    let (runtime, session_id, _workflow_id, _endpoint_id, _test_root) =
        runtime_with_idle_workflow();
    let source = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.visible_in_freeform())
        .expect("visible source agent should exist");
    let initial_focus = runtime
        .owned
        .session_store
        .read()
        .get_session(&session_id)
        .expect("session should exist")
        .focused_agent_id()
        .map(str::to_string);
    let orphan_worktree = runtime
        .owned
        .config_projection
        .snapshot()
        .workflow_runtime_artifact_root()
        .join("instances")
        .join(&session_id)
        .join("unreferenced-instance");
    std::fs::create_dir_all(&orphan_worktree).expect("orphan worktree fixture should be created");
    let orphan = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(
            source.clone(),
            &session_id,
            &orphan_worktree.to_string_lossy(),
        );
    assert!(!orphan.visible_in_freeform());
    assert!(runtime
        .owned
        .session_store
        .read()
        .get_session(&session_id)
        .expect("session should exist")
        .workflow_runtime_instances()
        .iter()
        .all(|instance| instance.worktree_id() != orphan_worktree.to_string_lossy()));

    runtime
        .owned
        .workflow_cleanup_runtime_instances_exclusive(&session_id)
        .expect("orphan cleanup should succeed");

    assert!(runtime.owned.agent_store.get_agent(orphan.id()).is_err());
    assert!(!orphan_worktree.exists());
    assert_eq!(
        runtime
            .owned
            .session_store
            .read()
            .get_session(&session_id)
            .expect("session should remain")
            .focused_agent_id(),
        initial_focus.as_deref()
    );
}

#[test]
fn deleting_session_removes_registered_workflow_runtime_worktrees() {
    let (runtime, session_id, workflow_id, endpoint_id, test_root) = runtime_with_idle_workflow();
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&test_root.0)
        .output()
        .expect("git init should run");
    std::fs::write(
        test_root.0.join("README.md"),
        "workflow runtime cleanup fixture\n",
    )
    .expect("fixture should be written");
    for args in [
        vec!["config", "user.email", "tests@chariox.invalid"],
        vec!["config", "user.name", "Chariox Tests"],
        vec!["add", "README.md"],
        vec!["commit", "-m", "fixture"],
    ] {
        let output = std::process::Command::new("git")
            .args(&args)
            .current_dir(&test_root.0)
            .output()
            .expect("git fixture command should run");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let instance_id = "workflow-instance-delete-test";
    let instance_root = runtime
        .owned
        .config_projection
        .snapshot()
        .workflow_runtime_artifact_root()
        .join("instances")
        .join(&session_id);
    std::fs::create_dir_all(&instance_root).expect("instance root should be created");
    let instance_worktree = instance_root.join(instance_id);
    let placement = crate::agent::GitWorktreePlacement {
        target_directory: Some(instance_worktree.display().to_string()),
        branch: None,
        from_ref: Some("HEAD".to_string()),
    };
    let registered_worktree = crate::git_worktree_placement::prepare_git_worktree(
        &placement,
        &test_root.0,
        None,
        "prepare session deletion test worktree",
    )
    .expect("runtime worktree should be created");
    let workflow = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_ref(&session_id, &workflow_id)
        .expect("workflow should resolve");
    let node_agent_ids = workflow
        .nodes()
        .iter()
        .map(|node| (node.id().to_string(), node.agent_id().to_string()))
        .collect::<std::collections::BTreeMap<_, _>>();
    runtime
        .owned
        .session_store
        .write()
        .register_workflow_runtime_instance(
            &session_id,
            crate::session::WorkflowEndpointRuntimeInstance::new(
                instance_id,
                &workflow_id,
                &endpoint_id,
                workflow.revision(),
                2,
                false,
                node_agent_ids,
                registered_worktree,
            ),
        )
        .expect("runtime instance should register");
    assert!(instance_worktree.exists());
    std::fs::write(instance_root.join("stale-runtime-note"), "obsolete")
        .expect("stray runtime artifact should be created");

    runtime
        .owned
        .delete_session_ref(&session_id, None)
        .expect("session deletion should succeed");

    assert!(!instance_worktree.exists());
    assert!(!instance_root.exists());
    let worktree_list = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&test_root.0)
        .output()
        .expect("git worktree list should run");
    assert!(worktree_list.status.success());
    assert!(!String::from_utf8_lossy(&worktree_list.stdout)
        .contains(&instance_worktree.display().to_string()));
}

#[tokio::test]
async fn pool_clone_binds_exact_stable_account_and_launch_ignores_later_default_change() {
    let (runtime, session_id, _workflow_id, _endpoint_id, test_root) = runtime_with_idle_workflow();
    let clone_worktree = test_root.0.join("clone-a");
    std::fs::create_dir_all(&clone_worktree).expect("clone test worktree should exist");

    // Register two managed accounts; the first is the default at bind time.
    let first = runtime
        .owned
        .provider_account_profiles
        .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "codex", "Pool First")
        .expect("first managed account profile should register");
    let second = runtime
        .owned
        .provider_account_profiles
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            "Pool Second",
        )
        .expect("second managed account profile should register");
    runtime
        .owned
        .provider_account_profiles
        .set_default(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &first.profile_id,
        )
        .expect("initial default should be set");

    // Bind the visible node agent to the exact stable profile id.
    let source_id = {
        let app = runtime.app.lock().await;
        app.agents()
            .get_session_agents(&session_id)
            .into_iter()
            .find(|agent| agent.alias() == Some("owned-workflow-agent"))
            .expect("aliased node agent should exist")
            .id()
            .to_string()
    };
    {
        let app = runtime.app.lock().await;
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &source_id,
                "dev-stub",
                None,
                None,
                Some(first.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("stable account binding should apply");
    }
    let source = runtime
        .owned
        .agent_store
        .get_agent(&source_id)
        .expect("source should resolve");
    assert_eq!(source.account_profile(), Some(first.profile_id.as_str()));

    // The pool clone carries the exact stable binding, not a sentinel.
    let clone_a = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(
            source.clone(),
            &session_id,
            &clone_worktree.to_string_lossy(),
        );
    assert_eq!(clone_a.alias(), Some("owned-workflow-agent-2"));
    assert_eq!(clone_a.provider(), source.provider());
    assert_eq!(clone_a.model(), source.model());
    assert_eq!(
        clone_a.account_profile(),
        Some(first.profile_id.as_str()),
        "clone must preserve the exact stable profile binding"
    );

    // Launch through the production prompt-launch seam: the request uses the
    // clone's bound profile id.
    let run_id = {
        let mut app = runtime.app.lock().await;
        app.ensure_prompt_provider_run_for_agent(&session_id, clone_a.id())
            .expect("clone provider run should launch")
    };
    let launched = runtime
        .owned
        .provider_store
        .get_run(&run_id)
        .expect("launched run should resolve");
    assert_eq!(launched.account_profile(), first.profile_id);

    // The provider default changes AFTER creation...
    runtime
        .owned
        .provider_account_profiles
        .set_default(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &second.profile_id,
        )
        .expect("default switch should succeed");

    // ...yet a pool clone provisioned afterwards still binds the original
    // stable id instead of following the moving default.
    let clone_c = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(source.clone(), &session_id, "wt-clone-c");
    assert_eq!(clone_c.account_profile(), Some(first.profile_id.as_str()));
    assert_ne!(clone_c.account_profile(), Some(second.profile_id.as_str()));

    // And a fresh relaunch of the existing clone still uses the original id.
    {
        let mut app = runtime.app.lock().await;
        app.end_agent_provider_run(&session_id, clone_a.id())
            .expect("previous run should retire");
    }
    crate::test_support::finish_provider_retirements_shared(&runtime.app).await;
    let relaunched_run_id = {
        let mut app = runtime.app.lock().await;
        app.ensure_prompt_provider_run_for_agent(&session_id, clone_a.id())
            .expect("relaunched clone provider run should start")
    };
    let relaunched = runtime
        .owned
        .provider_store
        .get_run(&relaunched_run_id)
        .expect("relaunched run should resolve");
    assert_eq!(relaunched.account_profile(), first.profile_id);
}

#[tokio::test]
async fn source_agent_profile_change_retires_idle_materialized_pool_copies() {
    let (runtime, session_id, workflow_id, endpoint_id, test_root) = runtime_with_idle_workflow();
    let source = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() == Some("owned-workflow-agent"))
        .expect("source workflow agent should exist");
    let workflow = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_ref(&session_id, &workflow_id)
        .expect("workflow should resolve");
    let previous_revision = workflow.revision();
    let node_id = workflow
        .nodes()
        .first()
        .expect("workflow should have one node")
        .id()
        .to_string();
    let primary_node_agents =
        std::collections::BTreeMap::from([(node_id.clone(), source.id().to_string())]);
    runtime
        .owned
        .session_store
        .write()
        .register_workflow_runtime_instance(
            &session_id,
            crate::session::WorkflowEndpointRuntimeInstance::new(
                "instance-primary",
                &workflow_id,
                &endpoint_id,
                previous_revision,
                1,
                true,
                primary_node_agents,
                test_root.0.display().to_string(),
            ),
        )
        .expect("primary instance should register");
    let clone = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(
            source.clone(),
            &session_id,
            &test_root.0.display().to_string(),
        );
    let clone_id = clone.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .register_workflow_runtime_instance(
            &session_id,
            crate::session::WorkflowEndpointRuntimeInstance::new(
                "instance-clone",
                &workflow_id,
                &endpoint_id,
                previous_revision,
                2,
                false,
                std::collections::BTreeMap::from([(node_id, clone_id.clone())]),
                test_root.0.display().to_string(),
            ),
        )
        .expect("clone instance should register");

    runtime
        .update_agent_profile(
            &session_id,
            source.id(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("updated-workflow-model".to_string()),
            None,
        )
        .await
        .expect("source profile should update and retire stale copies");

    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain");
    assert_eq!(
        session
            .workflow(&workflow_id)
            .expect("workflow should remain")
            .revision(),
        previous_revision + 1
    );
    assert_eq!(session.workflow_runtime_instances().len(), 1);
    let primary = session
        .workflow_runtime_instance("instance-primary")
        .expect("primary should remain");
    assert!(primary.primary());
    assert_eq!(primary.workflow_revision(), previous_revision + 1);
    assert!(runtime.owned.agent_store.get_agent(&clone_id).is_err());
}

#[tokio::test]
async fn source_agent_substitute_change_retires_idle_materialized_pool_copies() {
    let (runtime, session_id, workflow_id, endpoint_id, test_root) = runtime_with_idle_workflow();
    let source = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() == Some("owned-workflow-agent"))
        .expect("source workflow agent should exist");
    let source = runtime
        .owned
        .agent_store
        .add_agent_substitute(
            source.id(),
            crate::agent::AgentSubstituteProfile::new(
                "codex",
                "gpt-5.6-sol",
                Some("high".to_string()),
            ),
        )
        .expect("source substitute should be configured");
    let workflow = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_ref(&session_id, &workflow_id)
        .expect("workflow should resolve");
    let previous_revision = workflow.revision();
    let node_id = workflow
        .nodes()
        .first()
        .expect("workflow should have one node")
        .id()
        .to_string();
    runtime
        .owned
        .session_store
        .write()
        .register_workflow_runtime_instance(
            &session_id,
            crate::session::WorkflowEndpointRuntimeInstance::new(
                "instance-primary",
                &workflow_id,
                &endpoint_id,
                previous_revision,
                1,
                true,
                std::collections::BTreeMap::from([(node_id.clone(), source.id().to_string())]),
                test_root.0.display().to_string(),
            ),
        )
        .expect("primary instance should register");
    let clone = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(
            source.clone(),
            &session_id,
            &test_root.0.display().to_string(),
        );
    let clone_id = clone.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .register_workflow_runtime_instance(
            &session_id,
            crate::session::WorkflowEndpointRuntimeInstance::new(
                "instance-clone",
                &workflow_id,
                &endpoint_id,
                previous_revision,
                2,
                false,
                std::collections::BTreeMap::from([(node_id, clone_id.clone())]),
                test_root.0.display().to_string(),
            ),
        )
        .expect("clone instance should register");

    runtime
        .update_agent_substitutes(
            &session_id,
            source.id(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::AgentSubstituteAction::Remove { index: 0 },
        )
        .await
        .expect("source substitute change should retire stale copies");

    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain");
    assert_eq!(
        session
            .workflow(&workflow_id)
            .expect("workflow should remain")
            .revision(),
        previous_revision + 1
    );
    assert_eq!(session.workflow_runtime_instances().len(), 1);
    let primary = session
        .workflow_runtime_instance("instance-primary")
        .expect("primary should remain");
    assert!(primary.primary());
    assert_eq!(primary.workflow_revision(), previous_revision + 1);
    assert!(runtime.owned.agent_store.get_agent(&clone_id).is_err());
}

#[test]
fn pool_aliases_and_ordinals_survive_durable_restart_without_collisions() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let source = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() == Some("owned-workflow-agent"))
        .expect("aliased source agent should exist");
    let copy_a = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(source.clone(), &session_id, "wt-restart-a");
    let copy_b = runtime
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(source.clone(), &session_id, "wt-restart-b");
    assert_eq!(copy_a.alias(), Some("owned-workflow-agent-2"));
    assert_eq!(copy_b.alias(), Some("owned-workflow-agent-3"));

    let workflow = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_ref(&session_id, &workflow_id)
        .expect("workflow should resolve");
    let node_agent_ids = workflow
        .nodes()
        .iter()
        .map(|node| (node.id().to_string(), node.agent_id().to_string()))
        .collect::<std::collections::BTreeMap<_, _>>();
    for (ordinal, primary) in [(1u16, true), (2, false), (3, false)] {
        runtime
            .owned
            .session_store
            .write()
            .register_workflow_runtime_instance(
                &session_id,
                crate::session::WorkflowEndpointRuntimeInstance::new(
                    format!("workflow-instance-restart-{ordinal}"),
                    &workflow_id,
                    &endpoint_id,
                    workflow.revision(),
                    ordinal,
                    primary,
                    node_agent_ids.clone(),
                    format!("wt-restart-{ordinal}"),
                ),
            )
            .expect("runtime instance should register");
    }

    // Durable boundary: agents, instances, and the session cross restarts as
    // serde documents. Round-trip each and rebuild the post-restart world only
    // from those documents.
    let live_agents: Vec<crate::agent::AgentInstance> = vec![source.clone(), copy_a, copy_b];
    let restored_agents: Vec<crate::agent::AgentInstance> =
        serde_json::from_value(serde_json::to_value(&live_agents).expect("agents should encode"))
            .expect("agents should decode");
    let restored_instances: Vec<crate::session::WorkflowEndpointRuntimeInstance> =
        serde_json::from_value(
            serde_json::to_value(
                runtime
                    .owned
                    .session_store
                    .read()
                    .get_session(&session_id)
                    .expect("session should resolve")
                    .workflow_runtime_instances()
                    .to_vec(),
            )
            .expect("instances should encode"),
        )
        .expect("instances should decode");
    let restored_session: crate::session::RuntimeSession = serde_json::from_value(
        serde_json::to_value(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should resolve"),
        )
        .expect("session should encode"),
    )
    .expect("session should decode");

    // Ordinals continue after restart without collisions.
    assert_eq!(restored_instances.len(), 3);
    assert_eq!(
        restored_session.next_workflow_runtime_instance_ordinal(&workflow_id, &endpoint_id),
        4
    );

    // Aliases stay user-facing and collision-free after restart.
    let mut fresh_agents = crate::agent::AgentService::new();
    for agent in restored_agents {
        fresh_agents.restore_agent(agent);
    }
    let restored_source = fresh_agents
        .get_agent(&source_id_of(&live_agents))
        .expect("restored source should resolve");
    let next_copy = fresh_agents.materialize_workflow_runtime_agent(
        restored_source.clone(),
        &session_id,
        "wt-restart-c",
    );
    assert_eq!(next_copy.alias(), Some("owned-workflow-agent-4"));

    // A squatter occupying the next suffix (e.g. a user-named agent restored
    // from durable state) forces the sequence to skip the collision.
    let squatter = crate::agent::AgentInstance::new(
        "agent-squatter-restart",
        crate::agent::generate_agent_ref(),
        &session_id,
        Some("owned-workflow-agent-5".to_string()),
        "dev-stub",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    fresh_agents.restore_agent(squatter);
    let skipped_copy = fresh_agents.materialize_workflow_runtime_agent(
        restored_source,
        &session_id,
        "wt-restart-d",
    );
    assert_eq!(skipped_copy.alias(), Some("owned-workflow-agent-6"));
}

fn source_id_of(agents: &[crate::agent::AgentInstance]) -> String {
    agents
        .iter()
        .find(|agent| agent.visible_in_freeform())
        .expect("visible source should exist")
        .id()
        .to_string()
}

struct TestRoot(std::path::PathBuf);

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(in crate::runtime) fn runtime_state_from_app(app: DaemonApp) -> KernelRuntimeState {
    let config_projection = app.config_projection_store();
    let session_store = app.session_state_store();
    let agent_store = app.agents().clone();
    let attachment_store = app.attachments().clone();
    let provider_store = app.providers().clone();
    let provider_process_tracking = app.provider_process_tracking_store();
    let slice_store = app.slices();
    let session_projection = app.session_state_projection_store();
    let provider_run_projection = app.provider_run_projection_store();
    let operational_history_store = app.operational_history_store();
    let durable_state_store = app.durable_state_store();
    let prompt_state_owner = app.prompt_state_owner();
    let active_turns = app.active_turn_store();
    let prompt_activity = app.prompt_activity_store();
    let prompt_workspace_claims = app.prompt_workspace_claim_store();
    let structured_output_records = app.structured_output_record_store();
    let terminal_stream = app.terminal_stream_store();
    let workflow_design_events = app.workflow_design_event_store();
    let metaagent_events = app.metaagent_event_store();
    let workspace_coordinator = app.workspace_coordinator();
    KernelRuntimeState::new_with_owned_state(
        Arc::new(Mutex::new(app)),
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    )
}

// MP-08/MP-10/MP-11 A01: instance nodes belong to the invoking agent, not the template.
#[test]
fn room_admission_concurrent_workflow_nodes_record_invoking_creator() {
    let (runtime, session_id, workflow_id, endpoint_id, _test_root) = runtime_with_idle_workflow();
    let actor = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .find(|agent| agent.alias() != Some("owned-workflow-agent"))
        .unwrap();
    runtime
        .owned
        .session_store
        .write()
        .set_workflow_endpoint_max_instances(&session_id, &workflow_id, &endpoint_id, 2)
        .unwrap();
    for message in ["first real dispatch", "second real dispatch"] {
        runtime
            .owned
            .workflow_enqueue_prompt_by_agent_and_maybe_start(
                &session_id,
                &workflow_id,
                &endpoint_id,
                Some(message.into()),
                None,
                None,
                Some(actor.id()),
                None,
                None,
                None,
            )
            .unwrap();
    }
    let copies = runtime
        .owned
        .agent_store
        .get_session_agents(&session_id)
        .into_iter()
        .filter(|agent| !agent.visible_in_freeform())
        .collect::<Vec<_>>();
    assert!(
        !copies.is_empty(),
        "second invocation must materialize an instance node"
    );
    for copy in copies {
        assert_eq!(
            copy.parent_agent_id(),
            Some(actor.id()),
            "new instance nodes need the initiator's immutable lineage"
        );
    }
}

// MP-08 / MP-10: launch completion can inspect an empty queue after admission
// observed Starting but before it committed the prompt. Recreate that ordering.
#[test]
fn workflow_queue_admission_wakes_a_provider_that_became_ready() {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let providers = runtime.owned.provider_store.clone();
    super::super::workflow::AFTER_WORKFLOW_QUEUE_ADMISSION.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |id| {
            let run = providers.get_run(id).unwrap();
            assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
            providers.mark_run_running(id).unwrap();
        }));
    });
    let (_, dispatches) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session,
            &workflow,
            &endpoint,
            Some("ready while admitting".into()),
            None,
            None,
        )
        .unwrap();
    assert!(dispatches.starting_provider_runs.is_empty());
    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    let agent = snapshot.workflow_runs()[0].node_runs()[0].agent_id();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, agent);
    assert!(active.is_none());
    assert_eq!(queued.len(), 1);
    assert_eq!(
        dispatches.project_queue_promotions,
        vec![(session, agent.to_string())],
        "ready queue must carry a wakeup even though the launch-completion wakeup was missed"
    );
}

#[tokio::test]
async fn gated_manual_entry_has_no_queue_or_run_before_worker_decision() {
    // The entry belongs to the endpoint owner `local`, not the Room owner.
    gated_manual_entry_waits_for_worker_decision("alice").await;
}

#[tokio::test]
async fn gated_manual_entry_of_the_room_owner_waits_for_worker_decision() {
    gated_manual_entry_waits_for_worker_decision(crate::session::DEFAULT_LOCAL_USER_ID).await;
}

async fn gated_manual_entry_waits_for_worker_decision(room_owner: &str) {
    use crate::durable_state::workflow_gate::{Operation, Outcome};
    use chariox_app_runtime::workflow_gate as gate;
    let (runtime, session_id, workflow_id, endpoint_id, _root) =
        runtime_with_idle_workflow_owned_by(room_owner);
    let component = b"journal-only test component";
    let digest = gate::sha256(component);
    assert!(matches!(
        runtime
            .owned
            .durable_state_store
            .gate(Operation::Put {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                digest: digest.clone(),
                component: component.to_vec(),
            })
            .unwrap(),
        Outcome::Unit
    ));
    {
        let mut service = runtime.owned.session_store.write();
        let mut session = service.get_session(&session_id).unwrap();
        session
            .workflow_mut(&workflow_id)
            .unwrap()
            .set_gate(Some(gate::Definition {
                abi: gate::ABI.into(),
                module_sha256: digest,
                config: Default::default(),
                config_sha256: gate::sha256(b"{}"),
            }));
        service.restore_session(session);
    }
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "gate_test_baseline")
        .unwrap();
    let (response, _) = runtime
        .execute_workflow_invoke_endpoint_request(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: workflow_id,
                endpoint_ref: endpoint_id,
                prompt: Some("unfiltered source text".into()),
                queue_ref: None,
                publication_invocation: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
        )
        .await;
    let LocalDaemonResponse::WorkflowEntryAccepted { entry } = response.unwrap() else {
        panic!("gate entry required");
    };
    assert_eq!(
        entry.disposition,
        crate::durable_state::workflow_gate::Disposition::Ready
    );
    let session = runtime
        .owned
        .session_store
        .read()
        .get_session(&session_id)
        .unwrap();
    assert!(session.workflow_queued_prompts().is_empty());
    assert!(session.workflow_runs().is_empty());
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .gate_entry(crate::session::DEFAULT_LOCAL_USER_ID, &entry.entry_id)
            .unwrap(),
        entry
    );
    assert_eq!(
        runtime
            .owned
            .agent_workflow_obligation_outcome(&session, &entry.entry_id)
            .unwrap(),
        None
    );
    let Outcome::Claim(Some(claim)) = runtime
        .owned
        .durable_state_store
        .gate(Operation::Claim {
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("entry should be claimable")
    };
    runtime
        .owned
        .durable_state_store
        .gate(Operation::Complete {
            id: entry.entry_id.clone(),
            token: claim.token,
            report: gate::Report {
                outcome: Ok(gate::Output {
                    decision: gate::Decision::Drop,
                    state: gate::State::default(),
                    reason: "irrelevant public fact".into(),
                    logs: vec![],
                }),
                fuel_consumed: 1,
                execution_ms: 1,
                profile: gate::PROFILE.into(),
            },
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .agent_workflow_obligation_outcome(&session, &entry.entry_id)
            .unwrap(),
        Some(true)
    );
}

#[test]
fn gated_schedule_admission_failure_retries_original_tick_and_preserves_budget() {
    use crate::durable_state::workflow_gate::{Disposition, Operation, Outcome};
    use chariox_app_runtime::workflow_gate as gate;
    let (runtime, session_id, workflow_id, endpoint_id, _root) = runtime_with_idle_workflow();
    let digest = gate::sha256(b"journal schedule component");
    runtime
        .owned
        .durable_state_store
        .gate(Operation::Put {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            digest: digest.clone(),
            component: b"journal schedule component".to_vec(),
        })
        .unwrap();
    {
        let mut sessions = runtime.owned.session_store.write();
        let mut session = sessions.get_session(&session_id).unwrap();
        session
            .workflow_mut(&workflow_id)
            .unwrap()
            .set_gate(Some(gate::Definition {
                abi: gate::ABI.into(),
                module_sha256: digest,
                config: Default::default(),
                config_sha256: gate::sha256(b"{}"),
            }));
        sessions.restore_session(session);
    }
    let schedule = runtime
        .owned
        .session_store
        .write()
        .create_workflow_watchdog(
            &session_id,
            &workflow_id,
            &endpoint_id,
            Some("default"),
            1,
            "one original tick".into(),
            crate::session::WorkflowWatchdogPolicy::Queue,
            Some(Some(1)),
        )
        .unwrap();
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "gate_schedule_test_baseline")
        .unwrap();
    let db = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    db.execute_batch("CREATE TRIGGER fail_gate_schedule BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' AND instr(NEW.payload_json,'workflow_gate_schedule_accepted')>0 BEGIN SELECT RAISE(FAIL,'injected gate schedule append failure'); END;").unwrap();
    assert!(runtime
        .owned
        .workflow_collect_due_watchdog_dispatches(schedule.next_run_at_ms())
        .is_empty());
    let failed = runtime
        .owned
        .session_store
        .read()
        .get_session(&session_id)
        .unwrap();
    let failed = failed
        .workflow_watchdogs()
        .iter()
        .find(|s| s.id() == schedule.id())
        .unwrap();
    assert_eq!(failed.next_run_at_ms(), schedule.next_run_at_ms());
    assert_eq!(failed.wakeups_executed(), 0);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    assert!(runtime
        .owned
        .durable_state_store
        .gate_entries(owner, &session_id, &workflow_id, None, 100)
        .unwrap()
        .0
        .is_empty());
    db.execute_batch("DROP TRIGGER fail_gate_schedule;")
        .unwrap();
    assert!(runtime
        .owned
        .workflow_collect_due_watchdog_dispatches(schedule.next_run_at_ms())
        .is_empty());
    let entries = runtime
        .owned
        .durable_state_store
        .gate_entries(owner, &session_id, &workflow_id, None, 100)
        .unwrap()
        .0;
    assert_eq!(entries.len(), 1);
    let accepted = runtime
        .owned
        .session_store
        .read()
        .get_session(&session_id)
        .unwrap();
    let accepted = accepted
        .workflow_watchdogs()
        .iter()
        .find(|s| s.id() == schedule.id())
        .unwrap();
    assert_eq!(accepted.wakeups_executed(), 1);
    assert!(!accepted.enabled());
    let Outcome::Claim(Some(claim)) = runtime
        .owned
        .durable_state_store
        .gate(Operation::Claim {
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("last admitted tick must survive budget exhaustion")
    };
    assert_eq!(
        claim
            .evaluation
            .input
            .trigger
            .as_ref()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["scheduled_for_ms"],
        serde_json::json!(schedule.next_run_at_ms())
    );
    runtime
        .owned
        .session_store
        .write()
        .set_workflow_watchdog_enabled(&session_id, schedule.id(), false)
        .unwrap();
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "owner_disabled_gate_schedule")
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .gate_entry(owner, &entries[0].entry_id)
            .unwrap()
            .disposition,
        Disposition::Cancelled
    );
}

fn unverified_refusal() -> DaemonError {
    DaemonError::ProviderProfileRefused {
        reason: crate::error::ProviderProfileRefusal::Unverified,
        provider: "codex".into(),
        account_name: "work".into(),
        requester: None,
    }
}

#[test]
fn refused_entry_waits_with_its_reason_until_the_gate_deadline() {
    assert_eq!(
        refused_entry(&unverified_refusal(), Some(2_000), 1_999),
        Some(RefusedEntry::Wait(
            crate::session::WorkflowNodeWaitingReason::ProviderProfileUnverified
        ))
    );
    assert_eq!(
        refused_entry(&unverified_refusal(), Some(2_000), 2_000),
        Some(RefusedEntry::Expired)
    );
    // The expired entry fails with the plain refusal an ungated invoke returns.
    assert_eq!(
        unverified_refusal().to_string(),
        "codex account `work`: has not been verified; retry, or choose Sign in for this account in Provider Accounts"
    );
}

/// Points the fixture's workflow agent at an exhausted Codex account, with
/// `substitutes` (dev-stub models) behind it.
fn exhaust_workflow_agent(runtime: &KernelRuntimeState, session_id: &str, substitutes: &[&str]) {
    let agent_id = runtime.owned.agent_store.get_session_agents(session_id)[0]
        .id()
        .to_string();
    // The Room's owner has an account of its own, used up until a reset.
    let owner = crate::account_profile::provider_account_authority_owner_user_id(
        &runtime.owned.config_projection.snapshot(),
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .owner_user_id(),
    );
    let account = runtime
        .owned
        .provider_account_profiles
        .create_managed(&owner, "codex", "Primary")
        .unwrap();
    crate::test_support::exhaust_provider_account(
        &runtime.owned.provider_account_profiles,
        &owner,
        "codex",
        &account.profile_id,
        crate::session::unix_epoch_ms() + 6 * 24 * 60 * 60 * 1000,
    )
    .unwrap();
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "codex",
            Some("gpt-test".to_string()),
            None,
            Some(account.profile_id),
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    for model in substitutes {
        runtime
            .owned
            .agent_store
            .add_agent_substitute(
                &agent_id,
                crate::agent::AgentSubstituteProfile::new("dev-stub", *model, None),
            )
            .unwrap();
    }
    // The fixture's idle process is retired, as after a restart: the entry
    // launches cold.
    if let Some(run) = runtime
        .owned
        .provider_store
        .get_run_for_agent(session_id, &agent_id)
    {
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session_id, run.id())
            .unwrap();
        runtime
            .owned
            .session_store
            .set_active_provider_run(session_id, None)
            .unwrap();
    }
}

fn first_node_run(
    runtime: &KernelRuntimeState,
    session_id: &str,
) -> crate::session::WorkflowNodeRun {
    runtime
        .owned
        .session_store
        .get_session(session_id)
        .unwrap()
        .workflow_runs()
        .iter()
        .find_map(|run| run.node_runs().first().cloned())
        .expect("the invoke created a workflow run")
}

/// A run of the fixture workflow whose entry node is Ready, and that node's ids.
fn ready_entry(
    runtime: &KernelRuntimeState,
    session: &str,
    workflow: &str,
    endpoint: &str,
) -> (String, String, String) {
    runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            session,
            workflow,
            endpoint,
            Some("review".into()),
            None,
            None,
        )
        .expect("the run is created");
    let run = runtime
        .owned
        .session_store
        .get_session(session)
        .unwrap()
        .workflow_runs()[0]
        .clone();
    let node = &run.node_runs()[0];
    (
        run.id().to_string(),
        node.id().to_string(),
        node.agent_id().to_string(),
    )
}

// S1 workflow node: a cold launch of an entry whose primary is exhausted uses
// the first substitute that can run, bound to that node's turn.
#[test]
fn workflow_entry_on_an_exhausted_primary_launches_on_the_substitute() {
    let (runtime, session, _workflow, _endpoint, _root) = runtime_with_idle_workflow();
    exhaust_workflow_agent(&runtime, &session, &["substitute-a", "substitute-b"]);
    let agent_id = runtime.owned.agent_store.get_session_agents(&session)[0]
        .id()
        .to_string();
    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();

    let (launch_agent, turn) = runtime
        .owned
        .admission_launch_profile(agent.clone(), Some("node-run-1"))
        .expect("the launch profile resolves");

    assert_eq!(launch_agent.provider(), "dev-stub");
    assert_eq!(launch_agent.model(), Some("substitute-a"));
    let turn = turn.expect("the launch is a substitute's");
    assert_eq!(turn.prompt_id, "pending:node-run-1");
    assert_eq!(turn.tried.len(), 1);
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .model(),
        agent.model(),
        "the stored profile never changes"
    );
    assert!(runtime
        .owned
        .terminal_stream
        .notice_records()
        .iter()
        .any(|notice| notice.message.starts_with("This turn runs on substitute-a")));
}

// S1 negative / R4 / S2: with every profile used up the node keeps its own
// profile (the launch is then refused and the entry waits), the wait names the
// account and when it is back, and a retry per pump pass tells the Room once.
#[test]
fn workflow_entry_with_every_profile_exhausted_waits_and_does_not_fail() {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    exhaust_workflow_agent(&runtime, &session, &[]);
    let (run_id, node_run_id, _) = ready_entry(&runtime, &session, &workflow, &endpoint);
    let agent = runtime.owned.agent_store.get_session_agents(&session)[0].clone();
    let refusal = runtime
        .owned
        .admission_launch_profile(agent.clone(), Some(&node_run_id))
        .expect_err("no profile can run: the refusal is the answer");
    assert!(matches!(
        refusal,
        DaemonError::ProviderProfileRefused {
            reason: crate::error::ProviderProfileRefusal::UsageExhausted,
            ..
        }
    ));

    let held: Vec<bool> = (0..3)
        .map(|_| {
            runtime.owned.workflow_hold_refused_entry(
                &session,
                &run_id,
                &node_run_id,
                agent.id(),
                crate::session::WorkflowNodeWaitingReason::ProviderProfileUsageExhausted,
                "Primary",
            )
        })
        .collect();

    assert_eq!(held, [true, false, false], "only the change is announced");
    let node = first_node_run(&runtime, &session);
    assert_ne!(node.status(), crate::session::WorkflowNodeRunStatus::Failed);
    assert_eq!(
        node.waiting_reason(),
        Some(crate::session::WorkflowNodeWaitingReason::ProviderProfileUsageExhausted)
    );
    assert_eq!(node.waiting_account(), Some("Primary"));
    assert!(node
        .waiting_until_ms()
        .is_some_and(|at| at > crate::session::unix_epoch_ms()));
    let waiting = runtime
        .owned
        .terminal_stream
        .notice_records()
        .into_iter()
        .filter(|notice| notice.message.starts_with("Waiting:"))
        .count();
    assert_eq!(waiting, 1, "one notice per state change, not one per retry");
}

// S5: a template's profile edit reaches the copy that still holds a run.
mod admission_substitute {
    use super::*;

    #[tokio::test]
    async fn edited_template_profile_reaches_the_next_runtime_copy() {
        let (runtime, session_id, workflow_id, endpoint_id, _test_root) =
            runtime_with_idle_workflow();
        let source = runtime
            .owned
            .agent_store
            .get_session_agents(&session_id)
            .into_iter()
            .find(|agent| agent.alias() == Some("owned-workflow-agent"))
            .expect("source workflow agent should exist");
        runtime
            .owned
            .session_store
            .write()
            .set_workflow_endpoint_max_instances(&session_id, &workflow_id, &endpoint_id, 3)
            .unwrap();
        let mut outcomes = Vec::new();
        for text in ["first run", "second run"] {
            outcomes.push(format!(
                "{:?}",
                runtime
                    .owned
                    .workflow_enqueue_prompt_and_maybe_start(
                        &session_id,
                        &workflow_id,
                        &endpoint_id,
                        Some(text.to_string()),
                        None,
                        None,
                    )
                    .map(|(outcome, _)| outcome)
                    .map_err(|error| error.to_string())
            ));
        }
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let busy_copy = session
            .workflow_runtime_instances()
            .iter()
            .find(|instance| !instance.primary() && instance.active_run_id().is_some())
            .unwrap_or_else(|| {
                panic!(
                    "the second run must hold a copy: {:?} {outcomes:?}",
                    session.workflow_runtime_instances()
                )
            });
        let copy_id = busy_copy
            .node_agent_ids()
            .values()
            .next()
            .expect("the copy has its agent")
            .clone();

        runtime
            .update_agent_profile(
                &session_id,
                source.id(),
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some("template-model-2".into()),
                None,
            )
            .await
            .expect("the template profile changes");

        let copy = runtime.owned.agent_store.get_agent(&copy_id).unwrap();
        assert_eq!(
            copy.model(),
            source.model(),
            "the running copy keeps its profile"
        );

        runtime
            .owned
            .workflow_enqueue_prompt_and_maybe_start(
                &session_id,
                &workflow_id,
                &endpoint_id,
                Some("third run".to_string()),
                None,
                None,
            )
            .expect("the next run can start on the updated template");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let old_instance = session
            .workflow_runtime_instance(busy_copy.id())
            .expect("the running copy still belongs to its original run");
        assert_eq!(old_instance.active_run_id(), busy_copy.active_run_id());
        let next = session
            .workflow_runtime_instances()
            .iter()
            .find(|instance| {
                !instance.primary()
                    && instance.id() != busy_copy.id()
                    && instance.active_run_id().is_some()
            })
            .expect("the third run takes a new copy");
        let next_id = next.node_agent_ids().values().next().unwrap();
        let next_agent = runtime.owned.agent_store.get_agent(next_id).unwrap();
        assert_eq!(
            next_agent.model(),
            Some("template-model-2"),
            "the next run uses the new template profile"
        );
    }
}

#[test]
fn refused_ungated_entry_waits_and_other_failures_keep_existing_handling() {
    assert_eq!(
        refused_entry(&unverified_refusal(), None, 1),
        Some(RefusedEntry::Wait(
            crate::session::WorkflowNodeWaitingReason::ProviderProfileUnverified
        ))
    );
    assert_eq!(
        refused_entry(
            &DaemonError::LocalTransport {
                operation: "dispatch",
                message: "busy".into(),
            },
            Some(2_000),
            1,
        ),
        None
    );
}

#[test]
fn waiting_reason_is_shown_while_ready_and_cleared_on_dispatch() {
    use crate::session::{WorkflowNodeRun, WorkflowNodeRunStatus, WorkflowNodeWaitingReason};
    let mut node_run =
        WorkflowNodeRun::new("node-run", "node", "agent", 0, WorkflowNodeRunStatus::Ready);
    node_run.set_waiting_reason(WorkflowNodeWaitingReason::ProviderProfileUnverified);
    let shown = serde_json::to_value(&node_run).unwrap();
    assert_eq!(shown["waiting_reason"], "provider_profile_unverified");
    node_run.set_status(WorkflowNodeRunStatus::Running);
    assert_eq!(node_run.waiting_reason(), None);
    assert!(serde_json::to_value(&node_run)
        .unwrap()
        .get("waiting_reason")
        .is_none());
    node_run.set_waiting_reason(WorkflowNodeWaitingReason::ProviderProfileUnverified);
    assert_eq!(node_run.waiting_reason(), None, "only a Ready node waits");
}

fn seed_test_opencode_go_catalog(runtime: &KernelRuntimeState, owner: &str, profile_id: &str) {
    let request = crate::local::GetProviderCatalogRequest {
        provider: Some("opencode".to_string()),
        account_profiles: std::collections::BTreeMap::from([(
            "opencode".to_string(),
            profile_id.to_string(),
        )]),
        ..Default::default()
    };
    let key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(owner, &request);
    let catalog = crate::provider::OpenCodeProviderCatalog {
        all: vec![crate::provider::OpenCodeProviderInfo {
            id: "opencode-go".to_string(),
            name: "opencode-go".to_string(),
            remote_machine_aliases: Vec::new(),
            models: std::collections::BTreeMap::from([(
                "kimi".to_string(),
                crate::provider::OpenCodeProviderModel {
                    id: "kimi".to_string(),
                    name: "kimi".to_string(),
                    status: "active".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: std::collections::BTreeMap::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: std::collections::BTreeMap::from([(
            "opencode-go".to_string(),
            "kimi".to_string(),
        )]),
        connected: vec!["opencode-go".to_string()],
    };
    runtime
        .owned
        .provider_catalog_projection
        .update_scoped(&key, catalog);
}

#[tokio::test]
async fn gated_workflow_invoke_with_unresolved_unauthenticated_default_agent_accepts_entry() {
    use crate::durable_state::workflow_gate::{Operation, Outcome};
    use chariox_app_runtime::workflow_gate as gate;

    let (runtime, session_id, workflow_id, endpoint_id, _root) = runtime_with_idle_workflow();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "opencode", "default")
        .expect("default opencode profile should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "opencode",
            &profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::NotConfigured,
            None,
            None,
            None,
            None,
        )
        .expect("marking opencode profile unauthenticated should succeed");
    seed_test_opencode_go_catalog(&runtime, owner, &profile.profile_id);

    // Replace the workflow node's agent with an unresolved (model = None) opencode agent.
    let agent = {
        let mut sessions = runtime.owned.session_store.write();
        runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "opencode")
                    .with_alias("gated-unauth-opencode")
                    .with_account_profile(profile.profile_id.clone()),
                &mut sessions,
            )
            .expect("spawning unresolved opencode agent should succeed")
    };
    assert_eq!(agent.model(), None);
    let component = b"journal-only gated lazy-model component";
    let digest = gate::sha256(component);
    assert!(matches!(
        runtime
            .owned
            .durable_state_store
            .gate(Operation::Put {
                owner: owner.into(),
                digest: digest.clone(),
                component: component.to_vec(),
            })
            .unwrap(),
        Outcome::Unit
    ));
    let new_endpoint_id = {
        let mut service = runtime.owned.session_store.write();
        let node = service
            .add_workflow_node_owned(
                &session_id,
                &workflow_id,
                agent.id(),
                owner.to_string(),
                owner.to_string(),
                "gated-unauth-opencode".to_string(),
            )
            .expect("adding unresolved opencode node should succeed");
        let ep = service
            .create_workflow_endpoint(
                &session_id,
                &workflow_id,
                node.id(),
                Some("gated-ep".into()),
            )
            .expect("creating gated endpoint should succeed");
        let mut session = service.get_session(&session_id).unwrap();
        session
            .workflow_mut(&workflow_id)
            .unwrap()
            .set_gate(Some(gate::Definition {
                abi: gate::ABI.into(),
                module_sha256: digest,
                config: Default::default(),
                config_sha256: gate::sha256(b"{}"),
            }));
        service.restore_session(session);
        ep.id().to_string()
    };
    let _ = endpoint_id;
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "gated_unauth_lazy_baseline")
        .unwrap();

    let (response, _) = runtime
        .execute_workflow_invoke_endpoint_request(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: workflow_id,
                endpoint_ref: new_endpoint_id,
                prompt: Some("gated invoke".into()),
                queue_ref: None,
                publication_invocation: None,
            },
            owner,
            None,
            None,
        )
        .await;
    assert!(
        matches!(response, Ok(LocalDaemonResponse::WorkflowEntryAccepted { .. })),
        "gated workflow invoke must accept entry at ingress without pre-admission provider refusal: {response:?}"
    );
}

#[tokio::test]
async fn queued_workflow_start_and_resume_preserve_state_and_lazily_resolve_default_agent() {
    let (runtime, session_id, workflow_id, _endpoint_id, _root) = runtime_with_idle_workflow();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "opencode", "default")
        .expect("default opencode profile should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "opencode",
            &profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::NotConfigured,
            None,
            None,
            None,
            None,
        )
        .expect("marking opencode profile unauthenticated should succeed");
    seed_test_opencode_go_catalog(&runtime, owner, &profile.profile_id);

    let unauth_agent = {
        let mut sessions = runtime.owned.session_store.write();
        runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "opencode")
                    .with_alias("queued-unauth-opencode")
                    .with_account_profile(profile.profile_id.clone()),
                &mut sessions,
            )
            .expect("spawning unresolved opencode agent should succeed")
    };
    assert_eq!(unauth_agent.model(), None);

    let (unauth_wf_id, unauth_ep_id) = {
        let mut service = runtime.owned.session_store.write();
        let wf = service
            .create_workflow(&session_id, Some("wf-queued-lazy".into()))
            .expect("creating workflow should succeed");
        let node = service
            .add_workflow_node_owned(
                &session_id,
                wf.id(),
                unauth_agent.id(),
                owner.to_string(),
                owner.to_string(),
                "queued-unauth-opencode".to_string(),
            )
            .expect("adding node should succeed");
        let ep = service
            .create_workflow_endpoint(&session_id, wf.id(), node.id(), Some("queued-ep".into()))
            .expect("creating endpoint should succeed");
        (wf.id().to_string(), ep.id().to_string())
    };
    let _ = workflow_id;
    runtime
        .owned
        .workflow_admit_prompt_transaction_with_invoker(
            &session_id,
            "queued_lazy_baseline",
            |sessions| {
                let queued = sessions.enqueue_workflow_prompt(
                    &session_id,
                    &unauth_wf_id,
                    &unauth_ep_id,
                    Some("background watchdog/pump invoke".into()),
                    None,
                    crate::session::WorkflowQueuedPromptSource::Scheduled,
                    None,
                )?;
                Ok(Some((
                    (),
                    Some(
                        crate::durable_state::workflow_invocation_provenance::WorkflowUserInvocation {
                            queue_item_id: queued.id().to_string(),
                            user_id: owner.to_string(),
                        },
                    ),
                )))
            },
            None,
        )
        .expect("admitting scheduled workflow prompt with invoker provenance should succeed");

    // Part A: non-RPC queued start path (watchdog / app-event pump / gate release) must lazily
    // resolve opencode-go default, refuse unauthenticated, and hold the durable run as Waiting.
    let err = match runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session_id)
    {
        Ok(_) => panic!("queued workflow start must refuse unauthenticated opencode-go default"),
        Err(err) => err,
    };
    assert!(
        matches!(
            err,
            DaemonError::ProviderProfileRefused {
                reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                ..
            }
        ),
        "expected ProviderProfileRefused::Unauthenticated, got: {err:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let held_run = session
        .workflow_runs()
        .iter()
        .find(|run| run.workflow_id() == unauth_wf_id.as_str())
        .expect("refused queued start must preserve durable WorkflowRun");
    assert_eq!(
        held_run.node_runs()[0].waiting_reason(),
        Some(crate::session::WorkflowNodeWaitingReason::ProviderProfileUnauthenticated)
    );

    // Part B: resuming a non-resumable (Running) run must return InvalidWorkflowRunState rather
    // than eagerly failing on provider authentication or template lookup.
    let (resume_err, _) = runtime
        .execute_workflow_resume_run_request(crate::local::ResumeWorkflowRunRequest {
            session_id: session_id.clone(),
            workflow_run_ref: held_run.id().to_string(),
        })
        .await;
    assert!(
        matches!(resume_err, Err(DaemonError::InvalidWorkflowRunState { .. })),
        "resuming non-resumable run must fail with InvalidWorkflowRunState, got: {resume_err:?}"
    );

    // Part C: removing the template workflow definition after a previously submitted run is
    // Stopped must NOT fail with WorkflowNotFound, and resuming must resolve the actual
    // materialized node_run.agent_id() lazily (not the removed template workflow's nodes).
    let claude_profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", "default")
        .expect("default claude profile should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "claude",
            &claude_profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .expect("marking claude profile authenticated should succeed");
    let resumed_agent = {
        let mut sessions = runtime.owned.session_store.write();
        runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "claude")
                    .with_alias("materialized-resumed-claude")
                    .with_account_profile(claude_profile.profile_id.clone()),
                &mut sessions,
            )
            .expect("creating unresolved materialized claude agent should succeed")
    };
    assert_eq!(resumed_agent.model(), None);
    let stopped_run_id = {
        let mut service = runtime.owned.session_store.write();
        let mut s = service.get_session(&session_id).unwrap();
        let stopped_id = format!("{}-stopped-materialized", held_run.id());
        let nr = held_run.node_runs()[0].clone();
        let mut node_run = crate::session::WorkflowNodeRun::new(
            format!("{}-nr", stopped_id),
            nr.node_id(),
            resumed_agent.id(),
            0,
            crate::session::WorkflowNodeRunStatus::Stopped,
        );
        node_run.set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
            "workflow-ack:stopped",
            "resume materialized node".to_string(),
            None,
            None,
        )));
        let mut custom_run = crate::session::WorkflowRun::new(
            stopped_id.clone(),
            &unauth_wf_id,
            held_run.endpoint_id(),
            nr.node_id(),
            Some("resume prompt".to_string()),
            None,
            vec![node_run],
            Vec::new(),
        )
        .with_creator(Some(resumed_agent.id().to_string()));
        custom_run.set_status(crate::session::WorkflowRunStatus::Paused);
        s.create_workflow_run(custom_run);
        s.remove_workflow(&unauth_wf_id);
        service.restore_session(s);
        stopped_id
    };
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "deleted_def_stopped_run")
        .unwrap();
    let (resumed, _) = runtime
        .execute_workflow_resume_run_request(crate::local::ResumeWorkflowRunRequest {
            session_id: session_id.clone(),
            workflow_run_ref: stopped_run_id,
        })
        .await;
    assert!(
        matches!(resumed, Ok(LocalDaemonResponse::WorkflowRunResumed { .. })),
        "resuming a Stopped run after deleting template workflow must succeed on node_run.agent_id(): {resumed:?}"
    );
    let updated_resumed_agent = runtime
        .owned
        .agent_store
        .get_agent(resumed_agent.id())
        .expect("materialized resumed agent should exist");
    let resolved_model = updated_resumed_agent.model().expect(
        "resuming stopped node run must lazily resolve concrete model on node_run.agent_id()",
    );
    assert_ne!(resolved_model, "default");
    assert!(
        updated_resumed_agent.effort().is_some(),
        "resuming stopped node run must lazily resolve concrete effort on node_run.agent_id()"
    );
}

#[tokio::test]
async fn workflow_invoke_offloads_blocking_resolution_and_records_room_list_change() {
    let (runtime, session_id, _workflow_id, _endpoint_id, _root) = runtime_with_idle_workflow();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    // Part 1: execute_workflow_invoke_endpoint_request must offload synchronous resolution/launch
    // via spawn_blocking so a slow cold catalog load does not stall sibling tasks on the same
    // current_thread Tokio runtime.
    let claude_profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", "default")
        .expect("default claude profile should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "claude",
            &claude_profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .expect("marking claude profile authenticated should succeed");
    let mut slow_config = runtime.owned.config_projection.snapshot();
    slow_config.provider_catalog_read_delay_ms = 250;
    runtime.owned.config_projection.update(slow_config);
    let claude_agent = {
        let mut sessions = runtime.owned.session_store.write();
        runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "claude")
                    .with_alias("slow-cold-claude")
                    .with_account_profile(claude_profile.profile_id.clone()),
                &mut sessions,
            )
            .expect("creating unresolved claude agent should succeed")
    };
    let (claude_wf_id, claude_ep_id) = {
        let mut service = runtime.owned.session_store.write();
        let wf = service
            .create_workflow(&session_id, Some("wf-slow-catalog".into()))
            .expect("creating workflow should succeed");
        let node = service
            .add_workflow_node_owned(
                &session_id,
                wf.id(),
                claude_agent.id(),
                owner.to_string(),
                owner.to_string(),
                "slow-cold-claude".to_string(),
            )
            .expect("adding node should succeed");
        let ep = service
            .create_workflow_endpoint(&session_id, wf.id(), node.id(), Some("slow-ep".into()))
            .expect("creating endpoint should succeed");
        (wf.id().to_string(), ep.id().to_string())
    };
    runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "slow_catalog_baseline")
        .unwrap();

    let sibling_ran_during_invoke = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sibling_flag = sibling_ran_during_invoke.clone();
    let invoke_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let invoke_done_for_sibling = invoke_done.clone();
    let sibling = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        if !invoke_done_for_sibling.load(std::sync::atomic::Ordering::SeqCst) {
            sibling_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let _ = runtime
        .execute_workflow_invoke_endpoint_request(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: claude_wf_id,
                endpoint_ref: claude_ep_id,
                prompt: Some("offloaded invoke".into()),
                queue_ref: None,
                publication_invocation: None,
            },
            owner,
            None,
            None,
        )
        .await;
    invoke_done.store(true, std::sync::atomic::Ordering::SeqCst);
    sibling.await.expect("sibling task should join");
    assert!(
        sibling_ran_during_invoke.load(std::sync::atomic::Ordering::SeqCst),
        "execute_workflow_invoke_endpoint_request must offload blocking catalog/launch work off the Tokio async worker thread"
    );

    // Part 2: verify_opencode_go_account_sync must record a room list change notification.
    let mut fast_config = runtime.owned.config_projection.snapshot();
    fast_config.provider_catalog_read_delay_ms = 0;
    runtime.owned.config_projection.update(fast_config);
    let opencode_profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "opencode", "default")
        .expect("default opencode profile should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "opencode",
            &opencode_profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::NotConfigured,
            None,
            None,
            None,
            None,
        )
        .expect("marking opencode profile unauthenticated should succeed");
    let before_seq = runtime.room_list_change_sequence();
    let _ = runtime
        .owned
        .verify_opencode_go_account_sync(owner, &opencode_profile.profile_id);
    assert!(
        runtime.room_list_change_sequence() > before_seq,
        "verify_opencode_go_account_sync must call record_room_list_change() after updating auth observation"
    );
}
