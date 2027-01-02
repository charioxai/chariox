// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3318: a step may start again only when no accepted answer stands, and the accepted answer is
//! stored before the agent hears that it was accepted.
use super::*;
use crate::session::WorkflowRunStatus;

const ANSWER: &str = "{\"status\":\"done\"}";

/// The step's agent hands in its final answer through the tool it uses.
fn answer_step(
    fixture: &WorkflowFailureFixture,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
    fixture
        .runtime
        .owned
        .dispatch_workflow_runtime_tool_call(
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL
                .to_string(),
            serde_json::json!({ "workflow_output_json": ANSWER }),
            crate::transport::runtime_tools::WorkflowRuntimeToolContext {
                session_id: fixture.session_id.clone(),
                workflow_run_ref: fixture.workflow_run_id.clone(),
                workflow_node_run_id: fixture.workflow_node_run_id.clone(),
                delivery_token: None,
                allowed_handoff_schema_refs: Vec::new(),
                workflow_run_output_schema_ref: None,
                workflow_intermediate_output_schema_ref: None,
                can_complete_workflow_run: true,
                can_emit_intermediate_workflow_run_output: true,
            },
        )
        .map(|(result, _)| result)
}

async fn admit_step(fixture: &WorkflowFailureFixture) {
    fixture
        .runtime
        .app
        .lock()
        .await
        .prompt_owner_submit_prepared_prompt(&fixture.session_id, fixture.prompt.clone(), false)
        .expect("the step is admitted");
}

fn assert_completed_with_its_answer(fixture: &WorkflowFailureFixture, case: &str) {
    let run = workflow_run_of(fixture).expect("the run is kept");
    assert_eq!(run.status(), WorkflowRunStatus::Completed, "{case}");
    assert_eq!(
        run.final_output()
            .map(crate::session::WorkflowOutputPayload::message),
        Some(ANSWER),
        "{case}: the accepted answer is the run's answer"
    );
    assert!(run.failure_events().is_empty(), "{case}: nothing failed");
    assert_eq!(
        workflow_step_status(fixture),
        Some(crate::session::WorkflowNodeRunStatus::Completed),
        "{case}"
    );
    assert!(
        !fixture
            .runtime
            .owned
            .prompt_workspace_claims
            .contains(&fixture.claim_id),
        "{case}: the finished step releases its folder"
    );
    let stored = fixture
        .runtime
        .owned
        .durable_state_store
        .load_active_workflow_runs(&fixture.host_daemon_id)
        .unwrap();
    assert!(stored.is_empty(), "{case}: no start finds it unfinished");
    for notice in fixture.runtime.owned.terminal_stream.notice_records() {
        let text = format!("{notice:?}");
        assert!(
            !text.contains("again") && !text.contains("Workflow failed"),
            "{case}: finished work never asks for the request again: {text}"
        );
    }
}

#[derive(Debug, Clone, Copy)]
enum End {
    Stop,
    Failure,
}

fn end_step(fixture: &WorkflowFailureFixture, end: End) {
    let owned = &fixture.runtime.owned;
    let step = admitted_step(fixture);
    match end {
        End::Stop => owned.workflow_cancel_prompt(&fixture.session_id, &step),
        End::Failure => owned
            .workflow_fail_provider_prompt(&fixture.session_id, &step, None, "the provider died")
            .map(|_| ()),
    }
    .expect("the end of the turn is settled");
}

#[tokio::test]
async fn a_turn_ended_after_the_accepted_answer_completes_the_run() {
    for end in [End::Stop, End::Failure] {
        let fixture = running_workflow_fixture(&format!("answered-{end:?}").to_lowercase()).await;
        admit_step(&fixture).await;
        assert_eq!(answer_step(&fixture).unwrap().payload["submitted"], true);
        end_step(&fixture, end);
        assert_completed_with_its_answer(&fixture, &format!("{end:?} after the answer"));
    }
}

#[tokio::test]
async fn a_turn_ended_after_the_run_completed_leaves_it_completed() {
    for end in [End::Stop, End::Failure] {
        let fixture = running_workflow_fixture(&format!("completed-{end:?}").to_lowercase()).await;
        admit_step(&fixture).await;
        answer_step(&fixture).unwrap();
        // The run is completed while its agent's turn is still closing.
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .complete_workflow_node_run_from_output(
                &fixture.session_id,
                &fixture.workflow_run_id,
                &fixture.workflow_node_run_id,
                None,
                None,
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .durable_state_store
            .persist_workflow_runtime_transition(
                &fixture
                    .runtime
                    .owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .unwrap(),
                "workflow_test_completed",
            )
            .unwrap();
        end_step(&fixture, end);
        assert_completed_with_its_answer(&fixture, &format!("{end:?} after the run completed"));
    }
}

#[tokio::test]
async fn an_answer_that_cannot_be_stored_is_refused_and_can_be_given_again() {
    let fixture = running_workflow_fixture("answer-not-stored").await;
    admit_step(&fixture).await;
    let connection = rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_every_workflow_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
             BEGIN SELECT RAISE(FAIL, 'injected answer append'); END;",
        )
        .unwrap();
    assert!(
        answer_step(&fixture).is_err(),
        "the agent never hears `accepted` for an answer that is not stored"
    );
    let run = workflow_run_of(&fixture).unwrap();
    assert!(
        !run.node_runs()[0].has_valid_pending_final_output(),
        "a refused answer does not stand"
    );
    assert_eq!(run.status(), WorkflowRunStatus::Running);
    connection
        .execute_batch("DROP TRIGGER fail_every_workflow_append;")
        .unwrap();
    answer_step(&fixture).expect("the answer is accepted once it can be stored");
    end_step(&fixture, End::Failure);
    assert_completed_with_its_answer(&fixture, "the second try");
}

#[tokio::test]
async fn a_kernel_stopped_right_after_the_accepted_answer_does_not_start_the_step_again() {
    let fixture = running_workflow_fixture("answered-then-killed").await;
    store_running_workflow(&fixture);
    admit_step(&fixture).await;
    answer_step(&fixture).unwrap();
    let mut fixture = restarted(fixture).await;
    for restart in 1..=3 {
        let case = format!("restart {restart}");
        assert_completed_with_its_answer(&fixture, &case);
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            fixture
                .runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "{case}: the finished step's turn is not started again"
        );
        fixture
            .runtime
            .recover_durable_runtime_after_restart()
            .await;
        assert_completed_with_its_answer(&fixture, &case);
        fixture = restarted(fixture).await;
    }
}

#[tokio::test]
async fn a_provider_that_dies_after_the_accepted_answer_asks_for_nothing_again() {
    let fixture = running_workflow_fixture("answered-provider-died").await;
    let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
    store_running_workflow(&fixture);
    answer_step(&fixture).unwrap();
    let diagnostic = "the provider process ended";
    let settled = fixture
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &fixture.session_id,
            &run_id,
            diagnostic,
            true,
            Some(&prompt_id),
            Some(
                crate::provider::ProviderRunTermination::explicit_provider_error(
                    "codex",
                    diagnostic,
                    crate::session::unix_epoch_ms(),
                ),
            ),
            Some(crate::provider::TurnOutcome::new(
                crate::provider::TurnOutcomeKind::ProviderCrashed,
                true,
                diagnostic,
            )),
        )
        .await
        .expect("the end of the turn is settled");
    assert!(settled);
    assert_completed_with_its_answer(&fixture, "the provider died");
    let session = fixture
        .runtime
        .owned
        .session_store
        .get_session(&fixture.session_id)
        .unwrap();
    assert!(
        fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, fixture.prompt.target_agent_id())
            .is_none(),
        "the turn has ended"
    );
    let outcomes = fixture
        .runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(
            &fixture.session_id,
            fixture.prompt.target_agent_id(),
            &prompt_id,
        )
        .unwrap();
    assert!(
        !format!("{outcomes:?}").contains("again"),
        "the finished turn's outcome asks for nothing: {outcomes:?}"
    );
}

// A person's Stop, Pause or Resume of a run whose answer was accepted finds it finished.
#[tokio::test]
async fn a_person_who_stops_pauses_or_resumes_an_answered_run_finds_it_completed() {
    for action in ["stop", "pause", "resume"] {
        let fixture = running_workflow_fixture(&format!("person-{action}")).await;
        answer_step(&fixture).unwrap();
        let mut sessions = fixture.runtime.owned.session_store.write();
        let (room, run_id) = (&fixture.session_id, &fixture.workflow_run_id);
        let run = match action {
            "stop" => sessions.cancel_workflow_run(room, run_id),
            "pause" => sessions.pause_workflow_run(room, run_id),
            _ => {
                // An earlier version stopped the step in spite of its answer.
                sessions
                    .stop_workflow_node_run(room, run_id, &fixture.workflow_node_run_id)
                    .unwrap();
                sessions.resume_workflow_run(room, run_id)
            }
        }
        .unwrap();
        assert_eq!(run.status(), WorkflowRunStatus::Completed, "{action}");
        assert_eq!(
            run.final_output()
                .map(crate::session::WorkflowOutputPayload::message),
            Some(ANSWER),
            "{action}"
        );
    }
}
