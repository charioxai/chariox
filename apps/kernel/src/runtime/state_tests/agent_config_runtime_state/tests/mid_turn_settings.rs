// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Settings changed while a turn runs: the provider's process takes them at the next finished
//! step and the same turn goes on in a new one.

use super::automatic_substitutes::{failing_task_turn_on, failing_turn_on, FailingTurn};
use crate::provider::ProviderRunState;
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;

const NEXT_MODEL: &str = "next-model";

async fn running_turn() -> FailingTurn {
    running(failing_turn_on("dev-stub").await).await
}

async fn running(turn: FailingTurn) -> FailingTurn {
    turn.run_in_worktree().await;
    // The provider has the request and is working on it.
    turn.runtime
        .owned
        .mark_active_prompt_delivery(
            &turn.session_id,
            &turn.agent_id,
            &turn.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(turn.failed_run_id.clone()),
            None,
        )
        .expect("delivery is marked");
    turn
}

/// What the provider's own output starts tracking for a running turn.
fn track_activity(turn: &FailingTurn) {
    turn.runtime
        .owned
        .prompt_activity
        .write()
        .entry(turn.failed_run_id.clone())
        .or_insert(crate::app::ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        });
}

async fn change_model(turn: &FailingTurn, model: &str) -> crate::agent::AgentInstance {
    turn.runtime
        .update_agent_profile(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(model.to_string()),
            None,
        )
        .await
        .expect("a running agent accepts a profile change")
}

fn settings_events(turn: &FailingTurn) -> Vec<serde_json::Value> {
    turn.runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "agent.settings_changed")
        .map(|event| event.payload)
        .collect()
}

fn settings_notices(turn: &FailingTurn) -> Vec<String> {
    turn.notices()
        .into_iter()
        .filter(|notice| notice.contains(" changed to ") || notice.contains(" changes to "))
        .collect()
}

#[tokio::test]
async fn the_turn_goes_on_in_a_new_process_when_the_model_changes() {
    let turn = running_turn().await;

    let agent = change_model(&turn, NEXT_MODEL).await;

    assert_eq!(agent.model(), Some(NEXT_MODEL));
    let old_run = turn.live_run().expect("the process keeps running");
    assert_eq!(old_run.id(), turn.failed_run_id);
    assert!(old_run.settings_stale());
    assert!(
        settings_notices(&turn).is_empty(),
        "nothing shows before the swap"
    );

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .expect("the swap succeeds");

    assert!(swapped);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("the turn goes on in a new process");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
    let prompt = turn.active_prompt().expect("the same turn is still active");
    assert_eq!(prompt.id(), turn.prompt_id);
    assert_eq!(
        prompt.durable_delivery_provider_run_id(),
        Some(new_run.id())
    );
    assert_eq!(
        settings_notices(&turn),
        vec![format!("Model changed to {NEXT_MODEL} by you, continuing.")]
    );
    let events = settings_events(&turn);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["changes"][0]["field"], "model");
    assert_eq!(events[0]["changes"][0]["new"], NEXT_MODEL);
    assert_eq!(events[0]["by"]["kind"], "person");
    assert_eq!(events[0]["applies"], "at_step_boundary");
    // The continuation is one durable recovery operation of the same turn, so a restart that
    // interrupts the swap finds it.
    assert!(prompt.durable_recovery_operation_id().is_some());
}

#[tokio::test]
async fn deferred_provider_change_cases() {
    {
        eprintln!("case: a_provider_change_that_waits_for_turn_end_survives_the_old_runs_output");
        assert_deferred_provider_change(false).await;
    }
    {
        eprintln!("case: a_deferred_provider_change_takes_effect_after_cancellation");
        assert_deferred_provider_change(true).await;
    }
}

async fn assert_deferred_provider_change(cancelled: bool) {
    let turn = running(failing_turn_on("claude").await).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let (updated, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            owner,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            crate::runtime::state::agent_settings_change::SettingsContext::person(),
        )
        .await
        .expect("the cross-provider change is accepted");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(turn.live_run().unwrap().id(), turn.failed_run_id);
    assert_eq!(turn.live_run().unwrap().provider(), "claude");

    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                resolved_resume_state: Some(
                    crate::provider::ProviderResumeState::from_claude_session_id("old-session"),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("late output from the old run is accepted");
    turn.queue_follow_up().await;
    if cancelled {
        let session = turn
            .runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        turn.runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &turn.agent_id)
            .unwrap();
    }
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the old turn settles and schedules the queued turn");

    if cancelled {
        // Structured abort settlement dispatches deferred queue promotions separately.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let (Some(next), Some(run)) = (turn.active_prompt(), turn.live_run()) {
                    if next.id() != turn.prompt_id
                        && run.id() != turn.failed_run_id
                        && next.durable_delivery_provider_run_id() == Some(run.id())
                    {
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancellation dispatches the queued turn on its replacement run");
    }

    let selected = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(selected.provider(), "dev-stub");
    assert_eq!(selected.model(), Some(NEXT_MODEL));
    assert_eq!(
        selected.provider_account_profile(),
        updated.provider_account_profile()
    );
    let old_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&turn.failed_run_id)
        .unwrap();
    assert_eq!(old_run.state(), ProviderRunState::Ended);
    assert_eq!(old_run.provider(), "claude");
    let next = turn.active_prompt().expect("the queued turn starts");
    assert_eq!(next.prompt(), "implement that solution");
    let new_run = turn.live_run().expect("the queued turn has a provider run");
    assert_eq!(next.durable_delivery_provider_run_id(), Some(new_run.id()));
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
    assert_eq!(
        new_run.account_profile(),
        updated.provider_account_profile()
    );
}

#[tokio::test]
async fn a_tool_call_that_is_still_running_is_never_ended() {
    let turn = running_turn().await;
    change_model(&turn, NEXT_MODEL).await;
    turn.runtime
        .owned
        .prompt_activity
        .write()
        .entry(turn.failed_run_id.clone())
        .or_insert(crate::app::ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        })
        .active_tools
        .insert(
            "tool-1".into(),
            crate::provider::ProviderPromptChunk {
                kind: crate::terminal::TerminalOutputKind::ProviderTool,
                merge_key: Some("tool-1".into()),
                bytes: b"{}".to_vec(),
            },
        );

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .expect("waiting is not an error");

    assert!(!swapped);
    assert_eq!(turn.live_run().unwrap().id(), turn.failed_run_id);
    assert!(settings_notices(&turn).is_empty());

    turn.runtime
        .owned
        .prompt_activity
        .write()
        .get_mut(&turn.failed_run_id)
        .unwrap()
        .active_tools
        .clear();
    assert!(turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap());
    assert_eq!(turn.live_run().unwrap().model(), NEXT_MODEL);
}

#[tokio::test]
async fn several_changes_of_one_step_restart_the_process_once() {
    let turn = running_turn().await;
    change_model(&turn, "interim-model").await;
    change_model(&turn, NEXT_MODEL).await;
    turn.runtime
        .update_agent_profile(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            None,
            Some(Some("high".to_string())),
        )
        .await
        .expect("effort changes too");

    assert!(turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap());

    let run = turn.live_run().unwrap();
    assert_eq!((run.model(), run.variant()), (NEXT_MODEL, Some("high")));
    assert_eq!(
        settings_notices(&turn),
        vec![format!(
            "Model changed to {NEXT_MODEL}, effort changed to high by you, continuing."
        )]
    );
    assert_eq!(
        settings_events(&turn).len(),
        3,
        "history keeps every request"
    );
    // The new process is current: another step boundary changes nothing.
    assert!(!turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, run.id())
        .await
        .unwrap());
}

#[tokio::test]
async fn a_change_taken_back_before_the_step_ends_shows_no_line() {
    let turn = running_turn().await;
    change_model(&turn, NEXT_MODEL).await;
    change_model(&turn, "primary-model").await;

    turn.runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap();

    assert!(settings_notices(&turn)
        .iter()
        .all(|notice| !notice.contains(NEXT_MODEL)));
}

#[tokio::test]
async fn a_stale_process_is_replaced_when_the_next_turn_starts() {
    let turn = running_turn().await;
    change_model(&turn, NEXT_MODEL).await;
    // The turn ends before any step boundary reached the swap.
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");
    assert!(turn.active_prompt().is_none());

    let next = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches");

    assert_ne!(next, turn.failed_run_id);
    let run = turn.runtime.owned.provider_store.get_run(&next).unwrap();
    assert_eq!(run.model(), NEXT_MODEL);
}

#[tokio::test]
async fn a_turn_that_is_ending_is_not_swapped() {
    let turn = running_turn().await;
    change_model(&turn, NEXT_MODEL).await;
    turn.runtime
        .owned
        .note_prompt_settlement_requested(&turn.failed_run_id);
    turn.runtime
        .owned
        .mark_prompt_completion_recorded(&turn.failed_run_id);

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap();

    assert!(!swapped);
}

fn tool_batch(status: &str) -> crate::provider::ProviderPromptSignalBatch {
    crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("tool-1".into()),
            bytes: serde_json::to_vec(&serde_json::json!({
                "id": "tool-1", "tool": "Bash", "status": status
            }))
            .unwrap(),
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn the_output_of_a_finished_tool_call_is_the_step_boundary() {
    let turn = running_turn().await;
    track_activity(&turn);
    change_model(&turn, NEXT_MODEL).await;
    let apply = |status: &'static str| {
        turn.runtime.apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            tool_batch(status),
        )
    };

    apply("running").await.expect("the tool call starts");
    assert_eq!(
        turn.live_run().unwrap().id(),
        turn.failed_run_id,
        "a tool call that has not finished keeps its process"
    );

    apply("completed").await.expect("the tool call ends");
    let run = turn.live_run().expect("the turn goes on");
    assert_ne!(run.id(), turn.failed_run_id);
    assert_eq!(run.model(), NEXT_MODEL);
    assert_eq!(turn.active_prompt().unwrap().id(), turn.prompt_id);
}

#[tokio::test]
async fn a_continuation_the_new_process_refuses_fails_the_turn_on_that_process() {
    let turn = running(failing_task_turn_on("dev-stub").await).await;
    let owned = &turn.runtime.owned;
    owned
        .bind_agent_task_run(
            &turn.session_id,
            &turn.agent_id,
            &turn.prompt_id,
            &turn.failed_run_id,
        )
        .expect("the turn is an admitted agent task");
    let task = owned
        .durable_state_store
        .agent_turn_or_continuation_task(&turn.session_id, &turn.agent_id, &turn.prompt_id)
        .unwrap()
        .expect("the turn has its task");
    // The owner blocks the task while the step ends: the new process cannot dispatch it.
    owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Block {
            task: task.task_id,
            prompt: turn.prompt_id.clone(),
            reason: "owner blocked it".into(),
        })
        .unwrap();
    change_model(&turn, NEXT_MODEL).await;

    turn.runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .expect_err("the continuation is refused");

    turn.assert_turn_failed();
}

#[tokio::test]
async fn agent_profile_turn_end_holds_the_active_process_and_updates_the_next_turn() {
    let turn = running_turn().await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (agent, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(agent.model(), Some("primary-model"));
    assert_eq!(
        agent.pending_profile().unwrap().model.as_deref(),
        Some(NEXT_MODEL)
    );

    let saved = turn
        .runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap()
        .into_iter()
        .rev()
        .find(|event| event.kind == "agent.updated")
        .unwrap();
    let restored: crate::agent::AgentInstance =
        serde_json::from_value(saved.payload["agent"].clone()).unwrap();
    assert_eq!(restored.pending_profile(), agent.pending_profile());
    assert!(!turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap());
    assert_eq!(turn.live_run().unwrap().id(), turn.failed_run_id);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the original turn completes");
    assert!(turn.active_prompt().is_none());
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some(NEXT_MODEL));
    assert!(agent.pending_profile().is_none());

    let next = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches");
    assert_ne!(next, turn.failed_run_id);
    assert_eq!(turn.live_run().unwrap().model(), NEXT_MODEL);

    let (idle, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("idle-model".into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::Now);
    assert_eq!(idle.model(), Some("idle-model"));
    assert!(idle.pending_profile().is_none());
}

#[tokio::test]
async fn agent_profile_turn_end_survives_reopening_the_kernel() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime, session_id, agent_id) =
        super::agent_config_runtime_with_config(config.clone()).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    runtime
        .update_agent_profile(
            &session_id,
            &agent_id,
            owner,
            Some("dev-stub".into()),
            None,
            Some("primary-model".into()),
            None,
        )
        .await
        .unwrap();
    {
        let mut app = app.lock().await;
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &session_id,
                "restart-test",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.prompt_owner_submit_prepared_prompt(
            &session_id,
            crate::session::PromptQueueItem::new(
                "restart-turn",
                attachment.id(),
                &agent_id,
                "finish this turn",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap();
    }
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, timing) = runtime
        .update_agent_profile_as(
            &session_id,
            &agent_id,
            owner,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(timing, crate::local::SettingsApplies::AtTurnEnd);
    drop(runtime);
    drop(app);

    let app = super::Arc::new(super::Mutex::new(
        super::DaemonApp::bootstrap(config).expect("reopen the durable kernel"),
    ));
    let runtime = super::owned_runtime_state(&app).await;
    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(agent.model(), Some("primary-model"));
    assert_eq!(
        agent.pending_profile().unwrap().model.as_deref(),
        Some(NEXT_MODEL)
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert!(!runtime
        .owned
        .apply_agent_profile_after_turn(&session, &agent_id)
        .unwrap());

    let completion = runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, None)
        .expect("the recovered turn settles");
    assert!(completion.is_some());
    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(agent.model(), Some(NEXT_MODEL));
    assert!(agent.pending_profile().is_none());
}

/// The provider's own `run_in_background` call: a child of the process, running.
fn background_launch_batch() -> crate::provider::ProviderPromptSignalBatch {
    crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("toolu_bg".into()),
            bytes: serde_json::to_vec(&serde_json::json!({
                "id": "toolu_bg", "tool": "Bash", "status": "completed",
                "started_at_ms": 1, "background": true, "finished_at_ms": null,
                "input": {"command": "sleep 600", "run_in_background": true}
            }))
            .unwrap(),
        }],
        ..Default::default()
    }
}

async fn launch_background_call(turn: &FailingTurn) {
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            background_launch_batch(),
        )
        .await
        .expect("the background call starts");
    turn.runtime
        .flush_provider_history(&turn.failed_run_id)
        .await
        .expect("its row is stored");
}

/// MP-08 stall RCA (row 525): a settings switch between turns ended the process that still ran
/// the agent's background command, and with it the command and the provider's notification.
#[tokio::test]
async fn a_stale_process_that_still_runs_a_background_call_is_kept_when_the_next_turn_starts() {
    let turn = running_turn().await;
    track_activity(&turn);
    launch_background_call(&turn).await;
    change_model(&turn, NEXT_MODEL).await;
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");

    let next = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches");

    assert_eq!(
        next, turn.failed_run_id,
        "the process that runs the command is not replaced while it runs"
    );
}

#[tokio::test]
async fn a_process_that_runs_a_background_call_is_not_swapped_at_a_step_boundary() {
    let turn = running_turn().await;
    track_activity(&turn);
    change_model(&turn, NEXT_MODEL).await;
    launch_background_call(&turn).await;

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .unwrap();

    assert!(!swapped);
    assert_eq!(turn.live_run().unwrap().id(), turn.failed_run_id);
}

/// Row 525, found by the live drill: a model switch of an agent between turns ended its provider
/// process at once, and the background command that process ran with it (and the notification).
#[tokio::test]
async fn a_model_switch_between_turns_keeps_the_process_that_runs_a_background_call() {
    let turn = running_turn().await;
    track_activity(&turn);
    launch_background_call(&turn).await;
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");
    assert!(turn.active_prompt().is_none());

    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            crate::runtime::state::agent_settings_change::SettingsContext::person(),
        )
        .await
        .expect("the switch is accepted");

    let run = turn.live_run().expect("the agent still has its run");
    assert_eq!(run.id(), turn.failed_run_id);
    assert_ne!(
        run.state(),
        ProviderRunState::Ended,
        "the process that runs the command is not ended by the switch"
    );
    // The person is told it waits, not that it applied.
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    let notices = settings_notices(&turn);
    assert!(
        notices.iter().any(|notice| notice.contains(NEXT_MODEL)
            && notice.contains("changes to")
            && notice.contains("background command ends")),
        "{notices:?}"
    );
    assert!(
        notices.iter().all(|notice| !notice.contains("changed to")),
        "{notices:?}"
    );
    // A follow-up while the command runs executes on that process, on the old model.
    let follow_up = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the follow-up launches");
    assert_eq!(follow_up, turn.failed_run_id);
    assert_ne!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&follow_up)
            .unwrap()
            .model(),
        NEXT_MODEL
    );

    // The command ends; the next turn starts the new process, whose first finished step says the
    // change took effect.
    let ended = crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("toolu_bg".into()),
            bytes: serde_json::to_vec(&serde_json::json!({
                "id": "toolu_bg", "tool": "Bash", "status": "completed",
                "started_at_ms": 1, "background": true, "finished_at_ms": 2,
                "input": {"command": "sleep 600", "run_in_background": true}
            }))
            .unwrap(),
        }],
        ..Default::default()
    };
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            ended,
        )
        .await
        .expect("the command ends");
    turn.runtime
        .flush_provider_history(&turn.failed_run_id)
        .await
        .expect("its end is stored");
    let replaced = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches");
    assert_ne!(replaced, turn.failed_run_id, "the new process starts");
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&replaced)
            .unwrap()
            .model(),
        NEXT_MODEL
    );
    // The replacement turn only returns text: no tool call, no step boundary.
    let reply = crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderOutput,
            merge_key: None,
            bytes: b"done".to_vec(),
        }],
        ..Default::default()
    };
    // The production pump prepares and applies each batch itself; the test wrapper is not on that path.
    let prepared = turn
        .runtime
        .prepare_owned_structured_output_batch(&turn.session_id, &replaced, reply)
        .expect("the batch is prepared");
    let _ = turn
        .runtime
        .apply_prepared_owned_structured_output_batch(
            &turn.session_id,
            &replaced,
            Vec::new(),
            prepared,
        )
        .await;
    let notices = settings_notices(&turn);
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains("changed to") && notice.contains(NEXT_MODEL)),
        "{notices:?}"
    );
}

/// Seeds `models` as the list of the local owner's default Claude account.
fn seed_claude_models(turn: &FailingTurn, models: &[&str]) {
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let account = turn
        .runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", "default")
        .expect("the default Claude account");
    crate::test_support::seed_account_models(
        &turn.runtime.owned.provider_catalog_projection,
        owner,
        "claude",
        &account.profile_id,
        models,
    );
}

async fn change_model_at_turn_end(
    turn: &FailingTurn,
    model: &str,
) -> Result<(crate::agent::AgentInstance, crate::local::SettingsApplies), crate::error::DaemonError>
{
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    // A hang is the failure under test: the bound only turns it into a clear test failure.
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        turn.runtime.update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(model.into()),
            None,
            None,
            context,
        ),
    )
    .await
    .expect("the change finishes after discovery")
}

async fn assert_applied_at_turn_end(turn: &FailingTurn, model: &str) {
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some(model));
    assert!(agent.pending_profile().is_none());
}

/// Row 814: on a busy kernel provider launches and output keep the app lock. A change that waits
/// for the turn end is a recorded intent and must not queue behind them.
#[tokio::test]
async fn an_at_turn_end_model_change_is_recorded_while_the_app_lock_is_held() {
    let turn = running(failing_turn_on("claude").await).await;
    seed_claude_models(&turn, &["primary-model", NEXT_MODEL]);

    let held = turn.runtime.app.lock().await;
    let (agent, applies) = change_model_at_turn_end(&turn, NEXT_MODEL)
        .await
        .expect("the change is recorded");
    drop(held);
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(agent.model(), Some("primary-model"));
    assert_eq!(
        agent.pending_profile().unwrap().model.as_deref(),
        Some(NEXT_MODEL)
    );

    assert_applied_at_turn_end(&turn, NEXT_MODEL).await;
}

/// The catalog scope a profile change of `turn`'s agent reads for the owner's default account.
fn default_account_catalog_key(turn: &FailingTurn, provider: &str) -> String {
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let account = turn
        .runtime
        .owned
        .provider_account_profiles
        .get(owner, provider, "default")
        .expect("the default account");
    let family = crate::provider::canonical_provider_family(provider).expect("a catalog");
    crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        owner,
        &crate::local::GetProviderCatalogRequest {
            provider: Some(provider.into()),
            account_profiles: std::collections::BTreeMap::from([(
                family.to_string(),
                account.profile_id,
            )]),
            ..Default::default()
        },
    )
}

/// A model of the offline Claude list discovery answers with when Claude lists no models.
const OFFLINE_CLAUDE_MODEL: &str = "claude-sonnet-5-5";

async fn assert_waiting_for_catalog(turn: &FailingTurn, change: impl std::future::Future) {
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), change)
            .await
            .is_err(),
        "the original request must wait for the account's model list"
    );
    let _app = turn
        .runtime
        .app
        .try_lock()
        .expect("the Room remains available");
}

#[tokio::test]
async fn row_2404_a_single_change_waits_for_discovery_and_applies_at_turn_end() {
    crate::test_support::isolated_env_test!();
    // A Claude that returns no model metadata: discovery answers with the offline list.
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let turn = running(failing_turn_on("claude").await).await;
    let key = default_account_catalog_key(&turn, "claude");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    // Discovery of this account cannot finish until the test releases it.
    let discovering = projection.lock_load(&key).await;

    let change = change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL);
    tokio::pin!(change);
    assert_waiting_for_catalog(&turn, change.as_mut()).await;
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some("primary-model"));
    assert!(agent.pending_profile().is_none());

    drop(discovering);
    let (agent, applies) = change.await.expect("the first request is recorded");
    assert!(projection.cached_scoped(&key).is_some());
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(
        agent.pending_profile().unwrap().model.as_deref(),
        Some(OFFLINE_CLAUDE_MODEL)
    );
    assert_applied_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL).await;
}

#[tokio::test]
async fn row_2404_a_turn_that_ends_during_discovery_leaves_no_pending_change() {
    crate::test_support::isolated_env_test!();
    let turn = running(failing_turn_on("claude").await).await;
    let key = default_account_catalog_key(&turn, "claude");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    let discovering = projection.lock_load(&key).await;

    let change = change_model_at_turn_end(&turn, NEXT_MODEL);
    tokio::pin!(change);
    assert_waiting_for_catalog(&turn, change.as_mut()).await;
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("settlement can finish while the list loads");
    seed_claude_models(&turn, &["primary-model", NEXT_MODEL]);
    drop(discovering);

    let (agent, applies) = change
        .await
        .expect("the first request applies to the idle agent");
    assert_eq!(applies, crate::local::SettingsApplies::Now);
    assert_eq!(agent.model(), Some(NEXT_MODEL));
    assert!(agent.pending_profile().is_none());
}

/// Row 814: a leased agent's turn runs on its worker, so a change for its turn end is refused at
/// once, and the refusal names the command that does work.
#[tokio::test]
async fn an_at_turn_end_change_of_a_leased_agent_is_refused_with_what_to_do() {
    let turn = running(failing_turn_on("claude").await).await;
    let mut leased = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    leased.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: "lease-1".into(),
        leased_agent_id: "leased-agent".into(),
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: None,
        worker_worktree_id: None,
    }));
    turn.runtime.owned.agent_store.write().restore_agent(leased);

    let refusal = change_model_at_turn_end(&turn, NEXT_MODEL)
        .await
        .expect_err("a leased agent keeps no change for its turn end");
    let message = refusal.to_string();
    assert!(message.contains("without --at-turn-end"), "{message}");
    assert!(message.contains("once its turn has ended"), "{message}");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some("primary-model"));
    assert!(agent.pending_profile().is_none());
}

#[tokio::test]
async fn row_2404_the_first_request_reports_the_discovery_failure() {
    crate::test_support::isolated_env_test!();
    // No Codex is installed, so every discovery of the Codex list fails.
    std::env::set_var(
        "CHARIOX_CODEX_BIN",
        std::env::temp_dir().join("chariox-no-codex-814"),
    );
    let turn = running(failing_turn_on("codex").await).await;
    let refusal = change_model_at_turn_end(&turn, NEXT_MODEL)
        .await
        .expect_err("the Codex list cannot be read");
    let message = refusal.to_string();
    assert!(!message.contains("is still loading"), "{message}");
    assert!(message.contains("could not be read"), "{message}");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert!(agent.pending_profile().is_none());
}

async fn clear_effort_at_turn_end(
    turn: &FailingTurn,
    effort: Option<String>,
) -> Result<(crate::agent::AgentInstance, crate::local::SettingsApplies), crate::error::DaemonError>
{
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        turn.runtime.update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            None,
            Some(effort),
            None,
            context,
        ),
    )
    .await
    .expect("the change finishes after discovery")
}

// Clearing effort must choose the preferred variant even if discovery is in flight.
#[tokio::test]
async fn clearing_effort_at_turn_end_resolves_the_same_with_a_cold_or_a_held_model_list() {
    crate::test_support::isolated_env_test!();
    clearing_effort_resolves_the_same_with_a_cold_or_a_held_model_list(None).await;
    // A blank effort is a clear, so it waits for a held list like `--clear-effort`.
}

#[tokio::test]
async fn a_blank_effort_at_turn_end_resolves_like_clearing_it() {
    crate::test_support::isolated_env_test!();
    clearing_effort_resolves_the_same_with_a_cold_or_a_held_model_list(Some("  ".into())).await;
}

async fn clearing_effort_resolves_the_same_with_a_cold_or_a_held_model_list(
    effort: Option<String>,
) {
    // No Codex is installed: only the list the test holds is ever read.
    std::env::set_var(
        "CHARIOX_CODEX_BIN",
        std::env::temp_dir().join("chariox-no-codex-814-effort"),
    );
    let turn = running(failing_turn_on("codex").await).await;
    turn.runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &turn.agent_id,
            "codex",
            Some("primary-model".into()),
            Some("low".into()),
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    let key = default_account_catalog_key(&turn, "codex");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    let discovering = projection.lock_load(&key).await;

    let change = clear_effort_at_turn_end(&turn, effort);
    tokio::pin!(change);
    assert_waiting_for_catalog(&turn, change.as_mut()).await;
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert!(agent.pending_profile().is_none());

    let account = turn
        .runtime
        .owned
        .provider_account_profiles
        .get(crate::session::DEFAULT_LOCAL_USER_ID, "codex", "default")
        .expect("the default Codex account");
    crate::test_support::seed_account_models(
        &projection,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "codex",
        &account.profile_id,
        &["primary-model"],
    );
    let mut catalog = projection.cached_scoped(&key).expect("the list is held");
    let model = catalog
        .all
        .iter_mut()
        .flat_map(|provider| provider.models.values_mut())
        .find(|model| model.id == "primary-model")
        .expect("the agent's model is listed");
    for variant in ["low", "medium", "high"] {
        model.variants.insert(variant.into(), serde_json::json!({}));
    }
    projection.update_scoped(&key, catalog);

    drop(discovering);
    let (agent, applies) = change
        .await
        .expect("the change uses the discovered variants");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(
        agent.pending_profile().unwrap().effort.as_deref(),
        Some("high")
    );
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.effort(), Some("high"));
}

async fn submit_next_prompt(
    turn: &FailingTurn,
    prompt_id: &str,
    text: &str,
) -> crate::app::KernelPromptSubmission {
    let attachment = turn
        .runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &turn.session_id,
                    format!("next-prompt-client-{prompt_id}"),
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )
        })
        .await
        .expect("attachment should attach");
    turn.runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: turn.session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                prompt_id,
                attachment.id(),
                &turn.agent_id,
                text,
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("next prompt should submit")
}

#[tokio::test]
async fn at_turn_end_model_change_replaces_stale_run_on_next_submitted_prompt() {
    let turn = running_turn().await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the active turn settles");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some(NEXT_MODEL));
    assert!(agent.pending_profile().is_none());

    let submission = submit_next_prompt(&turn, "next-after-turn-end", "run on next model").await;
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = submission
        .dispatch
        .expect("started prompt carries a local dispatch");
    assert_ne!(
        dispatch.provider_run_id, turn.failed_run_id,
        "next submitted prompt must launch a fresh provider run instead of reusing the stale run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "stale run must be retired before starting the next turn"
    );
    let new_run = turn.live_run().expect("fresh provider run is live");
    assert_eq!(new_run.id(), dispatch.provider_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
}

#[tokio::test]
async fn at_turn_end_provider_effort_and_service_tier_change_applies_on_next_submitted_prompt() {
    let turn = running(failing_turn_on("claude").await).await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            Some(Some("high".into())),
            Some(Some("fast".into())),
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the active turn settles");

    let submission = submit_next_prompt(&turn, "next-cross-provider", "run on dev-stub").await;
    let dispatch = submission
        .dispatch
        .expect("started prompt carries a local dispatch");
    assert_ne!(dispatch.provider_run_id, turn.failed_run_id);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_eq!(new_run.id(), dispatch.provider_run_id);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
    assert_eq!(new_run.variant(), Some("high"));
    assert_eq!(new_run.service_tier(), Some("fast"));
}

#[tokio::test]
async fn at_turn_end_replaces_stale_run_for_queued_prompt_on_complete_local_prompt_with_advance() {
    let turn = running_turn().await;
    turn.queue_follow_up().await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let queued = turn
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session, &turn.agent_id)
        .expect("follow-up prompt is queued");

    let completion = turn
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &turn.session_id,
            &turn.agent_id,
            Some(&turn.failed_run_id),
            &queued,
            Some(&turn.prompt_id),
        )
        .await
        .expect("completion succeeds")
        .expect("active prompt completed");
    let started_next = completion
        .completion
        .started_next
        .expect("queued prompt starts on the replacement run");
    assert_eq!(started_next.prompt(), "implement that solution");

    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some(NEXT_MODEL));
    assert!(agent.pending_profile().is_none());
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
}

#[tokio::test]
async fn stale_run_with_background_command_keeps_process_on_submitted_prompt_until_command_ends() {
    let turn = running_turn().await;
    track_activity(&turn);
    launch_background_call(&turn).await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");

    let during_bg =
        submit_next_prompt(&turn, "follow-up-during-bg", "check background progress").await;
    let during_bg_dispatch = during_bg
        .dispatch
        .expect("follow-up during background command dispatches");
    assert_eq!(
        during_bg_dispatch.provider_run_id, turn.failed_run_id,
        "process running a background command must not be ended on follow-up submission"
    );
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("follow-up settles");

    let ended = crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("toolu_bg".into()),
            bytes: serde_json::to_vec(&serde_json::json!({
                "id": "toolu_bg", "tool": "Bash", "status": "completed",
                "started_at_ms": 1, "background": true, "finished_at_ms": 2,
                "input": {"command": "sleep 600", "run_in_background": true}
            }))
            .unwrap(),
        }],
        ..Default::default()
    };
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            ended,
        )
        .await
        .expect("background command ends");
    turn.runtime
        .flush_provider_history(&turn.failed_run_id)
        .await
        .expect("background command end is stored");

    let after_bg = submit_next_prompt(&turn, "after-bg-ends", "run on next model now").await;
    let after_bg_dispatch = after_bg
        .dispatch
        .expect("prompt after background command dispatches");
    assert_ne!(
        after_bg_dispatch.provider_run_id, turn.failed_run_id,
        "once the background command ends, the next submitted prompt must replace the stale run"
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_eq!(new_run.id(), after_bg_dispatch.provider_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
}

#[tokio::test]
async fn metaagent_event_wake_defers_stale_idle_run_to_queue_promotion() {
    let turn = running_turn().await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the turn completes");
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    let attachment = turn
        .runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &turn.session_id,
                    "metaagent-event-client",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )
        })
        .await
        .unwrap();

    let dispatches = turn.runtime.owned.metaagent_event_prompt_for_metaagent(
        &turn.session_id,
        &agent,
        "agent.message",
        None,
        attachment.id(),
        "wake",
        "wake after settings change",
        serde_json::json!({}),
        "test".into(),
    );
    assert!(
        dispatches.local.is_empty(),
        "wake event must not dispatch directly onto the stale idle run"
    );
    assert_eq!(
        dispatches.project_queue_promotions,
        vec![(turn.session_id.clone(), turn.agent_id.clone())],
        "wake event must route through queue promotion to replace the stale run"
    );

    let started = turn
        .runtime
        .advance_project_queued_prompt_after_settlement(&turn.session_id, &turn.agent_id)
        .await
        .expect("queue promotion starts the wake turn on a fresh run");
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let active = turn
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &turn.agent_id)
        .expect("promoted wake prompt is active");
    assert_eq!(active.id(), started.id());
    assert_eq!(
        active.durable_delivery_provider_run_id(),
        Some(new_run.id())
    );
}

#[tokio::test]
async fn complete_local_prompt_with_queued_advance_defers_stale_run_without_pending_profile() {
    let turn = running(failing_turn_on("claude").await).await;
    turn.queue_follow_up().await;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert!(turn.live_run().unwrap().settings_stale());

    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let queued = turn
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session, &turn.agent_id)
        .expect("follow-up prompt is queued");

    let completion = turn
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &turn.session_id,
            &turn.agent_id,
            Some(&turn.failed_run_id),
            &queued,
            Some(&turn.prompt_id),
        )
        .await
        .expect("completion succeeds")
        .expect("active prompt completed");
    let started_next = completion
        .completion
        .started_next
        .expect("queued prompt starts on the replacement run");
    assert_eq!(started_next.prompt(), "implement that solution");
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
}

#[tokio::test]
async fn at_turn_end_replaces_stale_run_for_owner_prompt_on_paused_metaagent_with_parked_backlog() {
    let turn = running_turn().await;
    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (_, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .unwrap();
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("active turn settles");
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "stale run retires cleanly at turn end even before the next prompt arrives"
    );

    turn.runtime
        .with_app_side_effect(|app| {
            app.sessions_mut().start_or_update_metaagent_task(
                &turn.session_id,
                &turn.agent_id,
                "paused task",
            )?;
            app.sessions_mut().set_metaagent_task_status(
                &turn.session_id,
                &turn.agent_id,
                crate::session::MetaagentTaskStatus::Paused,
            )?;
            let attachment = crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &turn.session_id,
                    "parked-note-client",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )?;
            app.prompt_owner_submit_prepared_prompt(
                &turn.session_id,
                crate::session::PromptQueueItem::new(
                    "parked-note",
                    attachment.id(),
                    &turn.agent_id,
                    "parked backlog note",
                    crate::session::PromptStatus::Queued,
                ),
                true,
            )
        })
        .await
        .expect("parked backlog note queues under paused task");

    let submission =
        submit_next_prompt(&turn, "owner-while-paused", "owner prompt while paused").await;
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = submission
        .dispatch
        .expect("owner prompt starts immediately ahead of parked backlog");
    assert_ne!(
        dispatch.provider_run_id, turn.failed_run_id,
        "owner prompt on a paused agent with a parked backlog must replace the stale run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement run is live");
    assert_eq!(new_run.id(), dispatch.provider_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
}

async fn setup_stale_run_with_held_sudo_backlog(
    prompt_id: &str,
) -> (FailingTurn, crate::attachment::RuntimeAttachment) {
    let turn = running(failing_task_turn_on("dev-stub").await).await;
    track_activity(&turn);
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("active turn settles");
    // Construct a live stale idle run (as when a run remained live across turn end due to a
    // completed background command or hot reload) to exercise fallback retirement in dispatch.
    {
        let mut agents = turn.runtime.owned.agent_store.write();
        agents
            .set_agent_runtime_profile_with_account_profile(
                &turn.agent_id,
                "dev-stub",
                Some(NEXT_MODEL.into()),
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
    }
    turn.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(&turn.failed_run_id)
        .expect("idle run marked stale for fallback retirement test");
    assert!(turn.live_run().unwrap().settings_stale());

    let crate::durable_state::agent_lifecycle::Outcome::Task(sudo_task) = turn
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: prompt_id.into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("sudo task begins")
    else {
        unreachable!()
    };
    turn.runtime.owned.sudo_turns.lock().unwrap().insert(
        "sudo-bg-entry".into(),
        crate::local::KernelSudoTurn {
            entry_id: "sudo-bg-entry".into(),
            session_id: turn.session_id.clone(),
            agent_id: turn.agent_id.clone(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            terminal_id: "term-1".into(),
            requester: None,
            prompt_id: None,
            provider_run_id: Some(turn.failed_run_id.clone()),
            task_id: Some(sudo_task.task_id),
            duration_minutes: 60,
            expires_at_ms: Some(crate::session::unix_epoch_ms() + 3_600_000),
            revision: 1,
            warning_sent: false,
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(600)),
            placement: None,
            limit_grant: None,
        },
    );
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    turn.runtime.owned.prompt_state_owner.hold_sudo_work(
        &session,
        &turn.agent_id,
        "sudo-bg-entry",
        prompt_id,
    );

    let attachment = turn
        .runtime
        .with_app_side_effect(|app| {
            let attachment = crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &turn.session_id,
                    format!("sudo-backlog-client-{prompt_id}"),
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )?;
            // Queue a deferred prompt so the initial retire_stale_local_run_for_next_turn
            // (skip_if_queued = true) returns early without flushing provider history.
            app.prompt_owner_submit_prepared_prompt(
                &turn.session_id,
                crate::session::PromptQueueItem::new(
                    "deferred-backlog-prompt",
                    attachment.id(),
                    &turn.agent_id,
                    "deferred while sudo work is held",
                    crate::session::PromptStatus::Queued,
                ),
                true,
            )?;
            Ok::<_, crate::error::DaemonError>(attachment)
        })
        .await
        .expect("deferred backlog prompt queues");
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(turn
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session, &turn.agent_id)
        .is_some());
    (turn, attachment)
}

#[tokio::test]
async fn fallback_stale_run_retirement_admits_prompt_when_history_flush_reveals_background_command()
{
    let prompt_id = "sudo-bg-prompt";
    let (turn, attachment) = setup_stale_run_with_held_sudo_backlog(prompt_id).await;

    let probe = turn
        .runtime
        .observe_provider_history_write_for_test(&turn.failed_run_id);
    struct ReleaseWrite(std::sync::Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release = ReleaseWrite(probe.resume.clone());

    // Emit a run_in_background tool row and pause its history append before it hits SQLite.
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            background_launch_batch(),
        )
        .await
        .expect("background call batch enqueues history write");
    tokio::time::timeout(std::time::Duration::from_secs(2), probe.reached.notified())
        .await
        .expect("history write task reaches probe");
    assert!(
        !turn
            .runtime
            .owned
            .run_has_running_background_calls(&turn.session_id, &turn.failed_run_id)
            .unwrap(),
        "background tool row must still be buffered before fallback retirement flushes history"
    );

    let (go, start) = tokio::sync::oneshot::channel();
    let submit = tokio::spawn({
        let runtime = turn.runtime.clone();
        let session_id = turn.session_id.clone();
        let agent_id = turn.agent_id.clone();
        let attachment_id = attachment.id().to_string();
        async move {
            start.await.unwrap();
            runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id,
                    prompt: crate::session::PromptQueueItem::new(
                        prompt_id,
                        &attachment_id,
                        &agent_id,
                        "continue sudo task while background command runs",
                        crate::session::PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
        }
    });
    *probe.finisher_task_id.lock().unwrap() = Some(submit.id());
    go.send(()).unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        probe.flush_selected.notified(),
    )
    .await
    .expect("fallback stale-run retirement must await flushing provider history");

    // Release the buffered run_in_background row so fallback retirement sees it and keeps the run.
    probe.resume.notify_one();

    let submission = tokio::time::timeout(std::time::Duration::from_secs(5), submit)
        .await
        .expect("submit finishes after history flush")
        .expect("submit task does not panic")
        .expect("prompt must admit onto the retained run after history flush reveals background command");
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = submission
        .dispatch
        .expect("started prompt carries a local dispatch");
    assert_eq!(
        dispatch.provider_run_id, turn.failed_run_id,
        "prompt must admit onto the retained run that owns the running background command"
    );
    assert_ne!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "run with a running background command must remain alive"
    );
}

#[tokio::test]
async fn fallback_stale_run_retirement_queues_prompt_when_concurrent_turn_starts_during_history_flush(
) {
    let prompt_id = "sudo-concurrent-prompt";
    let (turn, attachment) = setup_stale_run_with_held_sudo_backlog(prompt_id).await;

    let probe = turn
        .runtime
        .observe_provider_history_write_for_test(&turn.failed_run_id);
    struct ReleaseWrite(std::sync::Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release = ReleaseWrite(probe.resume.clone());

    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("buffered-output".into()),
                    bytes: b"buffered provider line".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .expect("output batch enqueues history write");
    tokio::time::timeout(std::time::Duration::from_secs(2), probe.reached.notified())
        .await
        .expect("history write task reaches probe");

    let (go, start) = tokio::sync::oneshot::channel();
    let submit = tokio::spawn({
        let runtime = turn.runtime.clone();
        let session_id = turn.session_id.clone();
        let agent_id = turn.agent_id.clone();
        let attachment_id = attachment.id().to_string();
        async move {
            start.await.unwrap();
            runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id,
                    prompt: crate::session::PromptQueueItem::new(
                        prompt_id,
                        &attachment_id,
                        &agent_id,
                        "prompt racing with concurrent active turn",
                        crate::session::PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
        }
    });
    *probe.finisher_task_id.lock().unwrap() = Some(submit.id());
    go.send(()).unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        probe.flush_selected.notified(),
    )
    .await
    .expect("fallback stale-run retirement must await flushing provider history");

    // Start a concurrent active turn while fallback retirement is yielded in flush_provider_history.
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(turn
        .runtime
        .owned
        .prompt_state_owner
        .admit_sudo_work_prompt(&session, &turn.agent_id, "sudo-bg-entry", "concurrent-turn"));
    let concurrent = turn
        .runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            crate::session::PromptQueueItem::new(
                "concurrent-turn",
                attachment.id(),
                &turn.agent_id,
                "concurrent active turn",
                crate::session::PromptStatus::Queued,
            ),
            false,
            false,
        )
        .expect("concurrent turn activates");
    assert!(matches!(
        concurrent,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));

    probe.resume.notify_one();

    let submission = tokio::time::timeout(std::time::Duration::from_secs(5), submit)
        .await
        .expect("submit finishes after history flush")
        .expect("submit task does not panic")
        .expect("prompt must queue behind the concurrent active turn instead of failing");
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));
}

/// An idle agent that has finished a turn and still holds a live provider run.
async fn idle_turn_on(provider: &str) -> FailingTurn {
    let turn = running(failing_turn_on(provider).await).await;
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("the initial turn settles");
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        turn.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &turn.agent_id)
            .is_none(),
        "the agent is idle"
    );
    assert!(
        turn.live_run().is_some(),
        "the idle agent still has a live provider run to retire"
    );
    turn
}

/// Row 814: on a busy kernel provider launches and output hold the app lock. An idle agent with a
/// live/parked provider run must still apply and persist profile changes (both immediate and
/// `--at-turn-end`) without blocking on the app lock for PTY retirement.
#[tokio::test]
async fn an_idle_agent_profile_change_applies_while_the_app_lock_is_held() {
    for at_turn_end in [false, true] {
        let turn = idle_turn_on("claude").await;
        seed_claude_models(&turn, &["primary-model", NEXT_MODEL]);
        let mut context = super::super::SettingsContext::person();
        context.at_turn_end = at_turn_end;

        let held = turn.runtime.app.lock().await;
        let (agent, applies) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            turn.runtime.update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                context,
            ),
        )
        .await
        .unwrap_or_else(|_| {
            panic!("idle profile change (at_turn_end={at_turn_end}) stalled behind the app lock")
        })
        .expect("idle profile change succeeds while app lock is held");
        drop(held);

        assert_eq!(applies, crate::local::SettingsApplies::Now);
        assert_eq!(agent.model(), Some(NEXT_MODEL));
        assert!(agent.pending_profile().is_none());
        let stored = turn
            .runtime
            .owned
            .agent_store
            .get_agent(&turn.agent_id)
            .unwrap();
        assert_eq!(stored.model(), Some(NEXT_MODEL));
    }
}

#[tokio::test]
async fn row_2404_an_idle_agent_applies_the_original_request_after_discovery() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let turn = idle_turn_on("claude").await;
    let key = default_account_catalog_key(&turn, "claude");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    let discovering = projection.lock_load(&key).await;

    let change = change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL);
    tokio::pin!(change);
    assert_waiting_for_catalog(&turn, change.as_mut()).await;
    drop(discovering);
    let (agent, applies) = change.await.expect("the idle agent changes immediately");
    assert_eq!(applies, crate::local::SettingsApplies::Now);
    assert_eq!(agent.model(), Some(OFFLINE_CLAUDE_MODEL));
}

/// Row 814: `chariox agent settings set` reads `GetAgentSettings` before sending
/// `UpdateAgentProfile`. Reading settings must have the same `Interactive` priority so
/// non-interactive load never starves the CLI path while direct `UpdateAgentProfile` succeeds.
#[test]
fn get_agent_settings_uses_interactive_priority() {
    let request =
        crate::local::LocalDaemonRequest::GetAgentSettings(crate::local::GetAgentSettingsRequest {
            session_id: None,
            agent: "provreg".into(),
        });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "settings-priority",
        None,
        None,
        &request,
    );
    assert_eq!(
        command.priority,
        crate::runtime::command::KernelCommandPriority::Interactive
    );
}

/// Row 814 (round 2): `update_agent_profile` marks an idle agent's live run as `Ended` before
/// persisting the updated profile. Even if a subsequent fallible step (such as
/// `persist_current_local_agent_profile`) returns `Err`, the ended run's PTY process and
/// `provider_process_tracking` entry must still be retired rather than orphaned.
#[tokio::test]
async fn an_idle_agent_profile_change_retires_ended_pty_even_if_persistence_fails() {
    let turn = idle_turn_on("dev-stub").await;
    turn.runtime
        .update_agent_profile(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("live-pty-model".into()),
            None,
        )
        .await
        .expect("initial idle model change retires the mock run");

    let live_run_id = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("dev-stub launches a real PTY run");
    let has_pty_before = turn
        .runtime
        .with_app_side_effect({
            let live_run_id = live_run_id.clone();
            move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
        })
        .await
        .unwrap();
    assert!(
        has_pty_before,
        "precondition: dev-stub run {live_run_id} must own a live PTY"
    );
    let tracking_before = turn.runtime.owned.provider_process_tracking.snapshot();
    assert!(
        tracking_before.run_processes.contains_key(&live_run_id)
            && !tracking_before.processes.is_empty(),
        "precondition: dev-stub run {live_run_id} must be tracked in provider_process_tracking"
    );

    // Fence the durable writer so `persist_current_local_agent_profile` returns `Err` after
    // `self.owned.update_agent_profile` has already ended `live_run_id`.
    turn.runtime
        .owned
        .durable_state_store
        .fence_writer()
        .expect("durable writer fences cleanly");

    let error = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .expect_err("profile persistence must fail once the durable writer is fenced");
    assert!(
        error.to_string().contains("durable_state.fenced")
            || error.to_string().to_lowercase().contains("fenced"),
        "expected fenced durable writer error, got: {error}"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&live_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );

    let retired = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let has_pty = turn
                .runtime
                .with_app_side_effect({
                    let live_run_id = live_run_id.clone();
                    move |app| {
                        Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
                    }
                })
                .await
                .unwrap();
            let tracking = turn.runtime.owned.provider_process_tracking.snapshot();
            if !has_pty
                && !tracking.run_processes.contains_key(&live_run_id)
                && tracking.processes.is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;

    if retired.is_err() {
        let has_pty = turn
            .runtime
            .with_app_side_effect({
                let live_run_id = live_run_id.clone();
                move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
            })
            .await
            .unwrap();
        let tracking = turn.runtime.owned.provider_process_tracking.snapshot();
        turn.runtime
            .remove_terminated_provider_processes(vec![live_run_id.clone()])
            .await;
        panic!(
            "terminated provider run {live_run_id} was left with an orphaned PTY or tracking entry after post-update persistence failed (has_pty={has_pty}, run_processes={:?}, processes_len={})",
            tracking.run_processes,
            tracking.processes.len()
        );
    }
}

/// An Antigravity ACP background launch (`run_command`, `invoke_subagent`, `schedule`, etc.):
/// ACP never emits a subsequent `tool_call_update` with `finished_at_ms`, so the event is marked
/// `ephemeral_background: true`.
fn ephemeral_background_launch_batch() -> crate::provider::ProviderPromptSignalBatch {
    crate::provider::ProviderPromptSignalBatch {
        chunks: vec![crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("antigravity-tool:call_1".into()),
            bytes: serde_json::to_vec(&serde_json::json!({
                "id": "call_1",
                "tool": "run_command",
                "status": "completed",
                "started_at_ms": 1,
                "background": true,
                "ephemeral_background": true,
                "finished_at_ms": null,
                "input": {"CommandLine": "cargo test"},
                "output": {"text": "running as a background task"}
            }))
            .unwrap(),
        }],
        ..Default::default()
    }
}

async fn launch_ephemeral_background_call(turn: &FailingTurn) {
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &turn.failed_run_id,
            Vec::new(),
            ephemeral_background_launch_batch(),
        )
        .await
        .expect("the ephemeral background tool row applies");
    turn.runtime
        .flush_provider_history(&turn.failed_run_id)
        .await
        .expect("its history row is stored");
}

/// Row 1088 (Cell 1): an idle Antigravity agent whose previous turn emitted an
/// `ephemeral_background` tool call must retire its live Antigravity run on `UpdateAgentProfile`
/// and run the next prompt on the new provider/account/model.
#[tokio::test]
async fn row1088_idle_agent_with_ephemeral_background_switches_provider_and_retires_old_run() {
    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    launch_ephemeral_background_call(&turn).await;
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("initial Antigravity turn completes");
    assert!(turn.active_prompt().is_none());

    let (updated, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            Some(Some("high".into())),
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .expect("idle profile switch from Antigravity to dev-stub succeeds");
    assert_eq!(
        applies,
        crate::local::SettingsApplies::Now,
        "ephemeral Antigravity background rows must not defer an idle provider switch"
    );
    assert_eq!(updated.provider(), "dev-stub");
    assert_eq!(updated.model(), Some(NEXT_MODEL));
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "old Antigravity run must be retired immediately on idle profile switch"
    );

    let submission = submit_next_prompt(&turn, "row1088-idle-next", "run on new provider").await;
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = submission
        .dispatch
        .expect("started prompt carries a local dispatch");
    assert_ne!(
        dispatch.provider_run_id, turn.failed_run_id,
        "next turn must not reuse the old Antigravity run"
    );
    let new_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&dispatch.provider_run_id)
        .expect("replacement run exists");
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
    assert_eq!(
        new_run.account_profile(),
        updated.provider_account_profile()
    );
    assert_eq!(new_run.variant(), Some("high"));
}

/// Row 1088 (Cell 1 defense in depth): even if a live idle run's `settings_stale` flag was not
/// set (for example after a hot reload or recovery), a run whose canonical provider family
/// disagrees with the agent's current profile must be retired instead of reused on the next turn.
#[tokio::test]
async fn row1088_idle_run_with_mismatched_canonical_provider_is_marked_stale_and_replaces_on_next_turn(
) {
    let turn = idle_turn_on("antigravity").await;
    // Simulate an agent record already moved to codex while an Antigravity run stayed live with
    // `settings_stale == false` (the exact state produced if a hot reload dropped `settings_stale`).
    {
        let mut agents = turn.runtime.owned.agent_store.write();
        agents
            .set_agent_runtime_profile_with_account_profile(
                &turn.agent_id,
                "codex",
                Some("gpt-6-luna".into()),
                Some("low".into()),
                Some("default".into()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
    }
    assert!(
        !turn.live_run().unwrap().settings_stale(),
        "precondition: live run does not carry the in-memory settings_stale flag"
    );
    assert!(
        turn.runtime
            .owned
            .local_run_settings_stale_for_next_turn(&turn.session_id, &turn.agent_id)
            .unwrap(),
        "canonical provider mismatch between live Antigravity run and Codex agent must mark run stale for next turn"
    );
    turn.runtime
        .retire_stale_local_run_for_next_turn(&turn.session_id, &turn.agent_id, false)
        .await
        .expect("retiring mismatched idle run succeeds");
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "mismatched Antigravity run must be ended before the next turn launches"
    );
}

/// Row 1088 (Cell 2): with a turn in flight on Antigravity (including an `ephemeral_background`
/// tool call), a turn-end profile switch stays pending (visible on `agent.pending_profile`),
/// steers and the active turn finish on the Antigravity run, and the next turn retires the old
/// run and runs on the new provider/account/model.
#[tokio::test]
async fn row1088_in_flight_turn_with_ephemeral_background_defers_profile_switch_and_applies_next_turn(
) {
    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    launch_ephemeral_background_call(&turn).await;

    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (pending_agent, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            Some(Some("high".into())),
            None,
            context,
        )
        .await
        .expect("deferred profile update while turn is in flight succeeds");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(pending_agent.provider(), "antigravity");
    let pending = pending_agent
        .pending_profile()
        .expect("pending_profile must be visible on the agent while the turn runs");
    assert_eq!(pending.provider, "dev-stub");
    assert_eq!(pending.model.as_deref(), Some(NEXT_MODEL));
    assert_eq!(pending.effort.as_deref(), Some("high"));

    // A steer into the in-flight turn stays on the current Antigravity run.
    let steer_prompt = crate::session::PromptQueueItem::new(
        "row1088-steer",
        "attachment-steer",
        &turn.agent_id,
        "keep going on current run",
        crate::session::PromptStatus::Queued,
    );
    let steer_dispatch = turn
        .runtime
        .prepare_local_active_prompt_steer_dispatch(&turn.session_id, &steer_prompt)
        .expect("steer dispatch resolves")
        .expect("steer targets the active turn");
    assert_eq!(
        steer_dispatch.provider_run_id, turn.failed_run_id,
        "steers into an in-flight turn must stay on the current run"
    );

    // Current turn finishes on Antigravity; the pending profile commits onto the agent.
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("active Antigravity turn settles");
    let settled_agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(settled_agent.provider(), "dev-stub");
    assert_eq!(settled_agent.model(), Some(NEXT_MODEL));
    assert!(settled_agent.pending_profile().is_none());

    // Next turn retires the stale Antigravity run and launches on dev-stub.
    let submission = submit_next_prompt(&turn, "row1088-after-inflight", "run on B").await;
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = submission
        .dispatch
        .expect("started prompt carries a local dispatch");
    assert_ne!(
        dispatch.provider_run_id, turn.failed_run_id,
        "next turn must launch a fresh run on B instead of reusing the Antigravity run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "old Antigravity run must be ended before starting the next turn"
    );
    let new_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&dispatch.provider_run_id)
        .expect("replacement run exists");
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
    assert_eq!(
        new_run.account_profile(),
        settled_agent.provider_account_profile()
    );
    assert_eq!(new_run.variant(), Some("high"));
}

/// Row 1088 (Cell 2 helper coverage): a sub-agent/helper on Antigravity whose turn launched an
/// `ephemeral_background` tool call must not be held by `holds_task_for_background_calls`, and
/// switching its profile applies cleanly on its next turn.
#[tokio::test]
async fn row1088_helper_with_ephemeral_background_switches_provider_cleanly() {
    let turn = running(failing_task_turn_on("antigravity").await).await;
    track_activity(&turn);
    // Mark the agent as a child helper of a parent agent in the same session.
    {
        let mut agents = turn.runtime.owned.agent_store.write();
        let mut child = agents.get_agent(&turn.agent_id).unwrap();
        child.set_parent_agent(Some(crate::agent::AgentRef::local("parent-agent")));
        agents.restore_agent(child);
    }
    launch_ephemeral_background_call(&turn).await;

    assert!(
        !turn
            .runtime
            .owned
            .holds_task_for_background_calls(
                &turn.session_id,
                &turn.agent_id,
                &turn.prompt_id,
                &turn.failed_run_id,
            )
            .expect("background hold check succeeds"),
        "ephemeral Antigravity background launches must not hold a helper task open"
    );

    let mut context = super::super::SettingsContext::person();
    context.at_turn_end = true;
    let (pending, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            context,
        )
        .await
        .expect("helper deferred profile switch succeeds");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert!(pending.pending_profile().is_some());

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .expect("helper active turn settles");

    let submission = submit_next_prompt(&turn, "row1088-helper-next", "helper turn on B").await;
    let dispatch = submission
        .dispatch
        .expect("helper next turn dispatches locally");
    assert_ne!(dispatch.provider_run_id, turn.failed_run_id);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&dispatch.provider_run_id)
        .expect("helper replacement run exists");
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.model(), NEXT_MODEL);
}

/// Launches a real `dev-stub` PTY run and admits an active turn on it, returning the run ID and
/// active prompt ID.
async fn start_real_pty_turn(turn: &FailingTurn, prompt_id: &str) -> (String, String) {
    turn.runtime
        .update_agent_profile(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("live-pty-model".into()),
            None,
        )
        .await
        .expect("idle model update retires the initial mock run");
    let submission = submit_next_prompt(turn, prompt_id, "real warm pty turn").await;
    let dispatch = submission
        .dispatch
        .expect("real dev-stub turn carries a local dispatch");
    let run_id = dispatch.provider_run_id.clone();
    let has_pty = turn
        .runtime
        .with_app_side_effect({
            let run_id = run_id.clone();
            move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&run_id))
        })
        .await
        .unwrap();
    assert!(
        has_pty,
        "precondition: run {run_id} owns a live PTY process"
    );
    assert!(
        turn.runtime
            .owned
            .provider_process_tracking
            .snapshot()
            .run_processes
            .contains_key(&run_id),
        "precondition: run {run_id} is tracked in provider_process_tracking"
    );
    (run_id, dispatch.prompt_id)
}

/// Row 1355: when `UpdateAgentProfile` (immediate or `--at-turn-end`) changes an agent's profile
/// during an active turn and no follow-up prompt is queued, the stale warm persistent provider
/// process must be retired cleanly at turn end rather than staying alive while idle.
#[tokio::test]
async fn row1355_mid_turn_profile_switch_retires_warm_process_at_turn_end_without_queued_prompt() {
    for at_turn_end in [false, true] {
        let turn = idle_turn_on("dev-stub").await;
        let (live_run_id, prompt_id) =
            start_real_pty_turn(&turn, &format!("row1355-turn-{at_turn_end}")).await;
        turn.runtime
            .owned
            .mark_active_prompt_delivery(
                &turn.session_id,
                &turn.agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(live_run_id.clone()),
                None,
            )
            .expect("active prompt marked delivered");

        let mut context = super::super::SettingsContext::person();
        context.at_turn_end = at_turn_end;
        let (_, applies) = turn
            .runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                context,
            )
            .await
            .expect("mid-turn profile switch succeeds");
        assert_ne!(applies, crate::local::SettingsApplies::Now);
        assert_eq!(
            turn.live_run().unwrap().id(),
            live_run_id,
            "warm process stays live while its in-flight turn is running"
        );

        // Turn finishes with NO queued prompt: the stale warm process must retire immediately.
        turn.runtime
            .settle_owned_provider_prompt(&turn.session_id, &live_run_id, true, false, true)
            .await
            .expect("in-flight turn settles");
        assert_eq!(
            turn.runtime
                .owned
                .provider_store
                .get_run(&live_run_id)
                .unwrap()
                .state(),
            ProviderRunState::Ended,
            "at_turn_end={at_turn_end}: stale warm run must end at turn completion even without a queued prompt"
        );
        assert!(
            turn.live_run().is_none(),
            "at_turn_end={at_turn_end}: agent must hold no live stale run after turn end"
        );
        let has_pty_after = turn
            .runtime
            .with_app_side_effect({
                let live_run_id = live_run_id.clone();
                move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
            })
            .await
            .unwrap();
        assert!(
            !has_pty_after,
            "at_turn_end={at_turn_end}: stale warm PTY process must be stopped at turn end"
        );
        assert!(
            !turn
                .runtime
                .owned
                .provider_process_tracking
                .snapshot()
                .run_processes
                .contains_key(&live_run_id),
            "at_turn_end={at_turn_end}: stale run process tracking must be cleared at turn end"
        );

        let next =
            submit_next_prompt(&turn, &format!("row1355-next-{at_turn_end}"), "next turn").await;
        let next_dispatch = next.dispatch.expect("next turn starts on a fresh run");
        assert_ne!(next_dispatch.provider_run_id, live_run_id);
        let new_run = turn
            .runtime
            .owned
            .provider_store
            .get_run(&next_dispatch.provider_run_id)
            .unwrap();
        assert_eq!(new_run.model(), NEXT_MODEL);
    }
}

/// Row 1355: mid-turn profile switches also retire the stale warm process when the active turn
/// ends via cancellation or non-terminal turn failure with no queued prompt.
#[tokio::test]
async fn row1355_mid_turn_profile_switch_retires_warm_process_on_cancel_and_failure_without_queue()
{
    for is_cancel in [true, false] {
        let turn = idle_turn_on("dev-stub").await;
        let (live_run_id, prompt_id) =
            start_real_pty_turn(&turn, &format!("row1355-end-{is_cancel}")).await;
        turn.runtime
            .owned
            .mark_active_prompt_delivery(
                &turn.session_id,
                &turn.agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(live_run_id.clone()),
                None,
            )
            .expect("active prompt marked delivered");

        let mut context = super::super::SettingsContext::person();
        context.at_turn_end = true;
        turn.runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                context,
            )
            .await
            .expect("mid-turn deferred profile switch succeeds");

        if is_cancel {
            let session = turn
                .runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            turn.runtime
                .owned
                .prompt_state_owner
                .begin_cancelling_active_prompt(&session, &turn.agent_id)
                .expect("prompt enters cancelling");
            turn.runtime
                .settle_owned_provider_prompt(&turn.session_id, &live_run_id, true, false, true)
                .await
                .expect("cancelled turn settles");
        } else {
            turn.runtime
                .fail_owned_provider_prompt(
                    &turn.session_id,
                    &live_run_id,
                    "transient provider turn error",
                    true,
                )
                .await
                .expect("failed turn settles");
        }

        assert_eq!(
            turn.runtime
                .owned
                .provider_store
                .get_run(&live_run_id)
                .unwrap()
                .state(),
            ProviderRunState::Ended,
            "is_cancel={is_cancel}: stale warm run must end cleanly when the turn ends without a queue"
        );
        let has_pty_after = turn
            .runtime
            .with_app_side_effect({
                let live_run_id = live_run_id.clone();
                move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
            })
            .await
            .unwrap();
        assert!(
            !has_pty_after,
            "is_cancel={is_cancel}: stale warm PTY process must be stopped when the turn ends"
        );
    }
}

/// Row 1355 defense in depth: if a warm run becomes stale before an undelivered non-steering
/// prompt dispatch reaches the provider, dispatch retires the stale run and reroutes the turn to
/// a fresh run matching the agent's updated profile instead of writing to the old process.
#[tokio::test]
async fn row1355_dispatch_off_stale_run_reroutes_undelivered_turn_to_fresh_profile() {
    let turn = idle_turn_on("dev-stub").await;
    turn.runtime
        .update_agent_profile(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("live-pty-model".into()),
            None,
        )
        .await
        .expect("idle model update retires the initial mock run");
    let submission =
        submit_next_prompt(&turn, "row1355-dispatch-race", "run on fresh profile").await;
    let dispatch = submission
        .dispatch
        .expect("initial submission produces an undelivered dispatch");
    let old_run_id = dispatch.provider_run_id.clone();

    // Profile switches before the dispatch writes to `old_run_id`.
    turn.runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .expect("profile switch while dispatch is undelivered succeeds");
    assert!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&old_run_id)
            .unwrap()
            .settings_stale(),
        "precondition: old run is marked settings_stale"
    );

    let accepted = turn
        .runtime
        .enqueue_prompt_dispatch_with_acceptance(&dispatch)
        .await
        .expect("dispatch reroutes off the stale run onto a fresh run");
    assert!(accepted, "rerouted prompt dispatch is accepted");
    let retired_old = turn
        .runtime
        .owned
        .provider_store
        .get_run(&old_run_id)
        .unwrap();
    assert_eq!(
        retired_old.state(),
        ProviderRunState::Ended,
        "stale run must be retired before writing the turn"
    );
    assert_eq!(
        retired_old.unwritten_prompt_to_redispatch(),
        Some(dispatch.prompt_id.as_str()),
        "retiring a stale run before prompt write must preserve the unwritten prompt against concurrent exit reconciliation"
    );
    let new_run = turn.live_run().expect("fresh replacement run is live");
    assert_ne!(new_run.id(), old_run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
    let active = turn.active_prompt().expect("turn remains active");
    assert_eq!(
        active.durable_delivery_provider_run_id(),
        Some(new_run.id())
    );
}

/// Row 1355 (`rev-o2432` P2): non-terminal dispatch failure (`fail_unprepared_prompt` where
/// `retire_failed_provider == false`) and direct `CompletePrompt` (`next_queued_prompt == None`)
/// must both retire a stale warm provider process when no follow-up prompt is queued.
#[tokio::test]
async fn row1355_non_terminal_dispatch_failure_and_direct_complete_retire_stale_warm_run_without_queue(
) {
    // Case 1: non-terminal `fail_unprepared_prompt` leaves the warm run alive unless turn-end
    // stale-run retirement runs.
    {
        let turn = idle_turn_on("dev-stub").await;
        turn.runtime
            .update_agent_profile(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some("live-pty-model".into()),
                None,
            )
            .await
            .expect("idle model update retires the initial mock run");
        let submission =
            submit_next_prompt(&turn, "row1355-unprepared-fail", "turn that fails prep").await;
        let dispatch = submission
            .dispatch
            .expect("submission produces local dispatch");
        let live_run_id = dispatch.provider_run_id.clone();

        let mut context = super::super::SettingsContext::person();
        context.at_turn_end = true;
        turn.runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                context,
            )
            .await
            .expect("mid-turn deferred profile switch succeeds");

        let _ = turn
            .runtime
            .fail_unprepared_prompt(
                dispatch,
                crate::error::DaemonError::LocalTransport {
                    operation: "prepare prompt",
                    message: "skill removed before dispatch".into(),
                },
            )
            .await;

        assert_eq!(
            turn.runtime
                .owned
                .provider_store
                .get_run(&live_run_id)
                .unwrap()
                .state(),
            ProviderRunState::Ended,
            "non-terminal dispatch failure must retire stale warm run when idle"
        );
        let has_pty_after = turn
            .runtime
            .with_app_side_effect({
                let live_run_id = live_run_id.clone();
                move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
            })
            .await
            .unwrap();
        assert!(
            !has_pty_after,
            "non-terminal dispatch failure must stop the stale warm PTY process"
        );
    }

    // Case 2: direct `complete_agent_prompt_with_external_authority` with `next_queued_prompt = None`.
    {
        let turn = idle_turn_on("dev-stub").await;
        let (live_run_id, _prompt_id) = start_real_pty_turn(&turn, "row1355-direct-complete").await;

        let mut context = super::super::SettingsContext::person();
        context.at_turn_end = true;
        turn.runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                context,
            )
            .await
            .expect("mid-turn deferred profile switch succeeds");

        turn.runtime
            .complete_agent_prompt_with_external_authority(
                &turn.session_id,
                &turn.agent_id,
                None,
                None,
            )
            .await
            .expect("direct CompletePrompt succeeds");

        assert_eq!(
            turn.runtime
                .owned
                .provider_store
                .get_run(&live_run_id)
                .unwrap()
                .state(),
            ProviderRunState::Ended,
            "direct CompletePrompt without queue must retire stale warm run"
        );
        let has_pty_after = turn
            .runtime
            .with_app_side_effect({
                let live_run_id = live_run_id.clone();
                move |app| Ok::<_, crate::error::DaemonError>(app.pty().has_process(&live_run_id))
            })
            .await
            .unwrap();
        assert!(
            !has_pty_after,
            "direct CompletePrompt without queue must stop the stale warm PTY process"
        );
    }
}

/// Row 1355 (`rev-o2432` P1): on a worker kernel running a leased agent, `agent.remote_execution()`
/// is `None` while `provider_run_projection.is_leased_provider_run(run.id())` is `true`.
/// `dispatch_off_stale_run` must never replace a leased worker run with an unleased local run.
#[tokio::test]
async fn row1355_dispatch_off_stale_run_skips_leased_worker_run() {
    let turn = idle_turn_on("dev-stub").await;
    let submission = submit_next_prompt(&turn, "row1355-leased-skip", "leased worker turn").await;
    let dispatch = submission
        .dispatch
        .expect("submission produces local dispatch");
    let leased_run_id = dispatch.provider_run_id.clone();
    turn.runtime
        .owned
        .provider_run_projection
        .mark_leased_provider_run(&leased_run_id);

    turn.runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .expect("profile update marks leased run stale");
    assert!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&leased_run_id)
            .unwrap()
            .settings_stale(),
        "precondition: leased run is marked stale"
    );

    let rerouted = turn
        .runtime
        .dispatch_off_stale_run(&dispatch)
        .await
        .expect("dispatch_off_stale_run returns cleanly for leased run");
    assert!(
        rerouted.is_none(),
        "dispatch_off_stale_run must skip leased worker runs instead of launching an unleased local run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&leased_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Running,
        "leased worker run must not be terminated by dispatch_off_stale_run"
    );
}

/// Row 1355 (`rev-o2432` P2): if the active prompt is cancelled while `dispatch_off_stale_run`
/// awaits `flush_provider_history`, it must abort without retiring the run or launching an
/// orphaned replacement process.
#[tokio::test]
async fn row1355_dispatch_off_stale_run_aborts_when_prompt_cancelled_during_history_flush() {
    let turn = idle_turn_on("dev-stub").await;
    let submission =
        submit_next_prompt(&turn, "row1355-cancel-race", "cancelled during flush").await;
    let dispatch = submission
        .dispatch
        .expect("submission produces local dispatch");
    let run_id = dispatch.provider_run_id.clone();

    turn.runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some(NEXT_MODEL.into()),
            None,
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .expect("profile update marks run stale");

    let probe = turn
        .runtime
        .observe_provider_history_write_for_test(&run_id);
    struct ReleaseWrite(std::sync::Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release = ReleaseWrite(probe.resume.clone());

    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &run_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row1355-buffered-output".into()),
                    bytes: b"buffered output".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .expect("output batch enqueues history write");
    tokio::time::timeout(std::time::Duration::from_secs(2), probe.reached.notified())
        .await
        .expect("history write task reaches probe");

    let (go, start) = tokio::sync::oneshot::channel();
    let reroute = tokio::spawn({
        let runtime = turn.runtime.clone();
        let dispatch = dispatch.clone();
        async move {
            start.await.unwrap();
            runtime.dispatch_off_stale_run(&dispatch).await
        }
    });
    *probe.finisher_task_id.lock().unwrap() = Some(reroute.id());
    go.send(()).unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        probe.flush_selected.notified(),
    )
    .await
    .expect("dispatch_off_stale_run awaits history flush");

    // Cancel the prompt while `flush_provider_history` is suspended.
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    turn.runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &turn.agent_id)
        .expect("active prompt enters Cancelling");

    probe.resume.notify_one();

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), reroute)
        .await
        .expect("reroute finishes after flush resumes")
        .expect("reroute task does not panic")
        .expect("dispatch_off_stale_run succeeds cleanly");
    assert!(
        result.is_none(),
        "cancelled prompt must not be rerouted onto a replacement run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&run_id)
            .unwrap()
            .state(),
        ProviderRunState::Running,
        "run must not be terminated out from under a Cancelling prompt"
    );
    assert_eq!(
        turn.live_run().unwrap().id(),
        run_id,
        "no orphaned replacement provider run should be launched for a cancelled prompt"
    );
}

/// Row 1355: if a prompt enters `Cancelling` while `dispatch_off_stale_run` awaits
/// `flush_provider_history`, or if a `Cancelling` prompt reaches `dispatch_off_ended_run` after
/// its stale run ended, `enqueue_prompt_dispatch_with_acceptance` must cleanly return `Ok(false)`
/// (dropped) with no error and no orphaned replacement provider run.
#[tokio::test]
async fn row1355_cancelling_prompt_during_stale_or_ended_reroute_drops_cleanly_without_orphan() {
    // Case 1: prompt enters Cancelling while `enqueue_prompt_dispatch_with_acceptance` awaits
    // `flush_provider_history` inside `dispatch_off_stale_run`.
    {
        let turn = idle_turn_on("dev-stub").await;
        let submission = submit_next_prompt(
            &turn,
            "row1355-enqueue-cancel-flush",
            "cancelled during enqueue flush",
        )
        .await;
        let dispatch = submission
            .dispatch
            .expect("submission produces local dispatch");
        let run_id = dispatch.provider_run_id.clone();

        turn.runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(NEXT_MODEL.into()),
                None,
                None,
                super::super::SettingsContext::person(),
            )
            .await
            .expect("profile update marks run stale");

        let probe = turn
            .runtime
            .observe_provider_history_write_for_test(&run_id);
        struct ReleaseWrite(std::sync::Arc<tokio::sync::Notify>);
        impl Drop for ReleaseWrite {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }
        let _release = ReleaseWrite(probe.resume.clone());

        turn.runtime
            .apply_owned_structured_output_batch(
                &turn.session_id,
                &run_id,
                Vec::new(),
                crate::provider::ProviderPromptSignalBatch {
                    chunks: vec![crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: Some("row1355-enqueue-buffered-output".into()),
                        bytes: b"buffered output".to_vec(),
                    }],
                    ..Default::default()
                },
            )
            .await
            .expect("output batch enqueues history write");
        tokio::time::timeout(std::time::Duration::from_secs(2), probe.reached.notified())
            .await
            .expect("history write task reaches probe");

        let (go, start) = tokio::sync::oneshot::channel();
        let enqueue = tokio::spawn({
            let runtime = turn.runtime.clone();
            let dispatch = dispatch.clone();
            async move {
                start.await.unwrap();
                runtime
                    .enqueue_prompt_dispatch_with_acceptance(&dispatch)
                    .await
            }
        });
        *probe.finisher_task_id.lock().unwrap() = Some(enqueue.id());
        go.send(()).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            probe.flush_selected.notified(),
        )
        .await
        .expect("enqueue awaits history flush");

        let session = turn
            .runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        turn.runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &turn.agent_id)
            .expect("active prompt enters Cancelling");
        probe.resume.notify_one();

        let accepted = tokio::time::timeout(std::time::Duration::from_secs(5), enqueue)
            .await
            .expect("enqueue finishes after flush resumes")
            .expect("enqueue task does not panic")
            .expect("cancelled dispatch drops without error");
        assert!(
            !accepted,
            "prompt cancelled during stale-run history flush must drop cleanly"
        );
        assert_eq!(
            turn.live_run().unwrap().id(),
            run_id,
            "no orphaned replacement run may be launched"
        );
    }

    // Case 2: prompt is Cancelling after its run already ended (simulating cancellation during
    // `retire_provider_run_process` before `dispatch_off_ended_run`).
    {
        let turn = idle_turn_on("dev-stub").await;
        let submission = submit_next_prompt(
            &turn,
            "row1355-ended-cancel",
            "cancelled after stale run ended",
        )
        .await;
        let dispatch = submission
            .dispatch
            .expect("submission produces local dispatch");
        let run_id = dispatch.provider_run_id.clone();

        let ended = turn
            .runtime
            .owned
            .provider_store
            .retire_run_before_prompt_write(&turn.session_id, &run_id, &dispatch.prompt_id)
            .expect("run retires before write");
        turn.runtime
            .owned
            .clear_active_provider_run_session_pointer(&turn.session_id, &run_id)
            .unwrap();
        turn.runtime.owned.provider_run_projection.update(ended);

        let session = turn
            .runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        turn.runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &turn.agent_id)
            .expect("active prompt enters Cancelling");

        let rerouted = turn
            .runtime
            .dispatch_off_ended_run(&dispatch)
            .await
            .expect("dispatch_off_ended_run returns cleanly for Cancelling prompt");
        assert!(
            rerouted.is_none(),
            "dispatch_off_ended_run must not launch an orphaned replacement run for a Cancelling prompt"
        );
        let accepted = turn
            .runtime
            .enqueue_prompt_dispatch_with_acceptance(&dispatch)
            .await
            .expect("cancelling prompt on ended run drops cleanly without InvalidProviderRunState");
        assert!(
            !accepted,
            "cancelling prompt on ended run must drop cleanly"
        );
        assert!(
            turn.live_run().is_none(),
            "dispatch_off_ended_run must not launch an orphaned replacement run for a Cancelling prompt"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn row2657_retiring_a_profile_tells_only_its_agent_which_covers_ended() {
    use crate::runtime::kernel_access::{process, CoveredJobRecord};
    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .unwrap();
    let owned = &turn.runtime.owned;
    let (live, _) = process::inspect(std::process::id()).unwrap();
    owned
        .provider_process_tracking
        .write()
        .agent_covered
        .insert(turn.failed_run_id.clone(), vec![live.clone()]);
    let file = turn.worktree.join("private-test-cover");
    std::fs::write(&file, b"test-only-cover").unwrap();
    let job = |name: &str| CoveredJobRecord {
        job_id: format!("job-{name}"),
        name: name.into(),
        sha256: [0; 32],
        file: file.clone(),
    };
    {
        let mut access = owned.kernel_access.lock().unwrap();
        access
            .reach_covered_jobs
            .insert(turn.failed_run_id.clone(), vec![job("hourly-watch")]);
        access
            .reach_covered_jobs
            .insert("other-run".into(), vec![job("unrelated")]);
    }
    let notices = || {
        owned
            .durable_state_store
            .agent_inbox(&turn.session_id, &turn.agent_id, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "access_ended")
            .collect::<Vec<_>>()
    };
    assert!(notices().is_empty());
    turn.runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            Some(Some("high".into())),
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .unwrap();
    let events = notices();
    assert_eq!(
        events.len(),
        1,
        "the next turn must know its watchers lost access"
    );
    // A settings change is never permission to start a turn, even when
    // there is no other work or an owner stopped the agent.
    let store = &owned.durable_state_store;
    assert!(store
        .agent_delivery_front(&turn.session_id, &turn.agent_id)
        .unwrap()
        .is_none());
    assert!(!store
        .agent_has_unread_work(&turn.session_id, &turn.agent_id)
        .unwrap());
    assert!(!owned
        .release_queued_for_stranded(&turn.session_id, &turn.agent_id)
        .unwrap());
    let notice = owned
        .queued_messages_notice(&turn.session_id, &turn.agent_id)
        .unwrap()
        .unwrap();
    assert!(notice.contains("lost kernel access"));
    assert!(notice.contains(&format!("after {}", events[0].sequence - 1)));
    assert!(!notice.contains("hourly-watch"));
    let payload = &events[0].payload;
    assert_eq!(payload["jobs"], serde_json::json!(["hourly-watch"]));
    assert_eq!(payload["pids"], serde_json::json!([live.pid]));
    assert!(payload["summary"]
        .as_str()
        .unwrap()
        .contains("chariox access cover"));
    let text = payload.to_string();
    for private in ["unrelated", "private-test-cover", "test-only-cover"] {
        assert!(!text.contains(private));
    }
    assert!(turn
        .runtime
        .reach_caller_for_run(&turn.failed_run_id)
        .is_err());
    assert!(!owned
        .provider_process_tracking
        .read()
        .agent_covered
        .contains_key(&turn.failed_run_id));
}

#[cfg(unix)]
#[tokio::test]
async fn row2657_profile_change_retires_reach_covered_jobs_and_files_immediately() {
    use crate::local::{KernelAccessGrant, KernelAccessTerm};
    use crate::runtime::kernel_access::{process, CoveredJobRecord, Grant, Refusal};

    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .unwrap();
    let owned = &turn.runtime.owned;
    let (live, _) = process::inspect(std::process::id()).unwrap();

    let own_file = turn.worktree.join("row2657-own-job.token");
    let other_file = turn.worktree.join("row2657-other-run-job.token");
    let grant_file = turn.worktree.join("row2657-grant-job.token");
    std::fs::write(&own_file, b"own-secret").unwrap();
    std::fs::write(&other_file, b"other-secret").unwrap();
    std::fs::write(&grant_file, b"grant-secret").unwrap();

    let own_digest = [0x11; 32];
    let other_digest = [0x22; 32];
    let grant_digest = [0x33; 32];

    let grant_ended = {
        let mut access = owned.kernel_access.lock().unwrap();
        access.reach_covered_jobs.insert(
            turn.failed_run_id.clone(),
            vec![CoveredJobRecord {
                job_id: "job-own".into(),
                name: "hourly-watch".into(),
                sha256: own_digest,
                file: own_file.clone(),
            }],
        );
        access.reach_covered_jobs.insert(
            "other-run".into(),
            vec![CoveredJobRecord {
                job_id: "job-other".into(),
                name: "other-watch".into(),
                sha256: other_digest,
                file: other_file.clone(),
            }],
        );
        access.grants.insert(
            "grant-live".into(),
            Grant {
                summary: KernelAccessGrant {
                    grant_id: "grant-live".into(),
                    owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    holder_pid: live.pid,
                    holder_executable: live.executable.clone(),
                    holder_harness: None,
                    term: KernelAccessTerm::UntilHolderExits,
                    expires_at_ms: None,
                    covered: Vec::new(),
                    covered_jobs: Vec::new(),
                    durable_identity_id: None,
                },
                holder: live,
                covered: Vec::new(),
                adopted: Vec::new(),
                covered_jobs: vec![CoveredJobRecord {
                    job_id: "job-grant".into(),
                    name: "grant-watch".into(),
                    sha256: grant_digest,
                    file: grant_file.clone(),
                }],
                clock: None,
            },
        );
        std::sync::Arc::clone(&access.grant_ended)
    };
    let notified = grant_ended.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    turn.runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("dev-stub".into()),
            None,
            Some(NEXT_MODEL.into()),
            Some(Some("high".into())),
            None,
            super::super::SettingsContext::person(),
        )
        .await
        .unwrap();

    // Immediately after profile change (without waiting for sweep_reach_covered_jobs):
    // the retired run's job entry and token file are gone, its digest carries EndedHolderExited,
    // and in-flight gateway waiters are woken.
    assert!(
        !own_file.exists(),
        "retired run's job token file must be deleted synchronously on profile change"
    );
    {
        let access = owned.kernel_access.lock().unwrap();
        assert!(
            !access.reach_covered_jobs.contains_key(&turn.failed_run_id),
            "retired run must be removed from reach_covered_jobs synchronously"
        );
        assert_eq!(
            access.ended_job_refusal(&own_digest),
            Some(Refusal::EndedHolderExited),
            "retired job digest must immediately report EndedHolderExited"
        );
        assert!(
            access.reach_covered_jobs.contains_key("other-run"),
            "unrelated run's covered jobs must remain intact"
        );
        assert!(
            access.grants.contains_key("grant-live")
                && access.grants["grant-live"].covered_jobs.len() == 1,
            "owner access grant covered jobs must remain intact"
        );
    }
    assert!(
        other_file.exists(),
        "unrelated run's job token file must not be deleted"
    );
    assert!(
        grant_file.exists(),
        "owner access grant's job token file must not be deleted"
    );
    tokio::time::timeout(std::time::Duration::from_millis(50), notified)
        .await
        .expect("retiring reach_covered_jobs must wake grant_ended waiters");
}

#[cfg(unix)]
#[tokio::test]
async fn row2657_execution_config_run_retirement_revokes_and_notifies_while_unrelated_and_live_jobs_stay(
) {
    use crate::local::{KernelAccessGrant, KernelAccessTerm};
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    use crate::runtime::kernel_access::{process, CoveredJobRecord, Grant, Refusal};
    use crate::session::EffectiveAgentExecutionConfig;

    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .unwrap();
    let owned = &turn.runtime.owned;
    let (live, _) = process::inspect(std::process::id()).unwrap();
    owned
        .provider_process_tracking
        .write()
        .agent_covered
        .insert(turn.failed_run_id.clone(), vec![live.clone()]);

    let own_file = turn.worktree.join("row2657-cfg-own.token");
    let other_file = turn.worktree.join("row2657-cfg-other.token");
    let grant_file = turn.worktree.join("row2657-cfg-grant.token");
    std::fs::write(&own_file, b"cfg-own").unwrap();
    std::fs::write(&other_file, b"cfg-other").unwrap();
    std::fs::write(&grant_file, b"cfg-grant").unwrap();

    let own_digest = [0x44; 32];
    let other_digest = [0x55; 32];
    let grant_digest = [0x66; 32];
    {
        let mut access = owned.kernel_access.lock().unwrap();
        access.reach_covered_jobs.insert(
            turn.failed_run_id.clone(),
            vec![CoveredJobRecord {
                job_id: "job-cfg-own".into(),
                name: "cfg-watch".into(),
                sha256: own_digest,
                file: own_file.clone(),
            }],
        );
        access.reach_covered_jobs.insert(
            "other-run".into(),
            vec![CoveredJobRecord {
                job_id: "job-cfg-other".into(),
                name: "other-watch".into(),
                sha256: other_digest,
                file: other_file.clone(),
            }],
        );
        access.grants.insert(
            "grant-cfg-live".into(),
            Grant {
                summary: KernelAccessGrant {
                    grant_id: "grant-cfg-live".into(),
                    owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    holder_pid: live.pid,
                    holder_executable: live.executable.clone(),
                    holder_harness: None,
                    term: KernelAccessTerm::UntilHolderExits,
                    expires_at_ms: None,
                    covered: Vec::new(),
                    covered_jobs: Vec::new(),
                    durable_identity_id: None,
                },
                holder: live.clone(),
                covered: Vec::new(),
                adopted: Vec::new(),
                covered_jobs: vec![CoveredJobRecord {
                    job_id: "job-cfg-grant".into(),
                    name: "grant-watch".into(),
                    sha256: grant_digest,
                    file: grant_file.clone(),
                }],
                clock: None,
            },
        );
    }

    let notices = || {
        owned
            .durable_state_store
            .agent_inbox(&turn.session_id, &turn.agent_id, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "access_ended")
            .collect::<Vec<_>>()
    };
    let next_config = EffectiveAgentExecutionConfig {
        mode: AgentExecutionMode::Plan,
        permission_level: AgentPermissionLevel::Required,
    };

    // 1. In-place turn-scoped config update on a live run keeps all covers intact.
    let in_place = owned
        .apply_agent_execution_config_to_provider(
            &turn.session_id,
            &turn.agent_id,
            next_config,
            false,
            false,
        )
        .unwrap();
    assert!(in_place.is_empty(), "turn-scoped update must not end run");
    assert!(own_file.exists());
    assert!(owned
        .kernel_access
        .lock()
        .unwrap()
        .reach_covered_jobs
        .contains_key(&turn.failed_run_id));
    assert!(owned
        .provider_process_tracking
        .read()
        .agent_covered
        .contains_key(&turn.failed_run_id));
    assert!(notices().is_empty());

    // 2. While a turn is active, even a working-directory change defers run retirement so live
    //    covers stay intact.
    let deferred = owned
        .apply_agent_execution_config_to_provider(
            &turn.session_id,
            &turn.agent_id,
            next_config,
            true,
            true,
        )
        .unwrap();
    assert!(deferred.is_empty(), "active turn must defer run retirement");
    assert!(own_file.exists());
    assert!(notices().is_empty());

    // 3. When idle and the working directory changes, the run ends through
    //    `terminate_run_for_profile_change`: its own job/process covers retire synchronously and
    //    the agent receives one next-turn notice, while unrelated runs and owner grants stay.
    let terminated = owned
        .apply_agent_execution_config_to_provider(
            &turn.session_id,
            &turn.agent_id,
            next_config,
            true,
            false,
        )
        .unwrap();
    assert_eq!(terminated, vec![turn.failed_run_id.clone()]);
    assert!(!own_file.exists());
    assert!(!owned
        .provider_process_tracking
        .read()
        .agent_covered
        .contains_key(&turn.failed_run_id));
    {
        let access = owned.kernel_access.lock().unwrap();
        assert!(!access.reach_covered_jobs.contains_key(&turn.failed_run_id));
        assert_eq!(
            access.ended_job_refusal(&own_digest),
            Some(Refusal::EndedHolderExited)
        );
        assert!(access.reach_covered_jobs.contains_key("other-run"));
        assert!(
            access.grants.contains_key("grant-cfg-live")
                && access.grants["grant-cfg-live"].covered_jobs.len() == 1
        );
    }
    assert!(other_file.exists());
    assert!(grant_file.exists());

    let events = notices();
    assert_eq!(
        events.len(),
        1,
        "agent must receive one access_ended notice"
    );
    assert_eq!(events[0].payload["jobs"], serde_json::json!(["cfg-watch"]));
    assert_eq!(events[0].payload["pids"], serde_json::json!([live.pid]));
    assert!(owned
        .durable_state_store
        .agent_delivery_front(&turn.session_id, &turn.agent_id)
        .unwrap()
        .is_none());
    let queued_hint = owned
        .queued_messages_notice(&turn.session_id, &turn.agent_id)
        .unwrap()
        .unwrap();
    assert!(queued_hint.contains("lost kernel access"));
}

#[cfg(unix)]
#[tokio::test]
async fn row2657_cover_reach_job_recheck_retires_existing_jobs_with_reason_and_wakes_waiter() {
    use crate::local::CoverKernelAccessJobRequest;
    use crate::runtime::kernel_access::{process, sha256_token, CoveredJobRecord, Refusal};
    use crate::runtime::state::kernel_access::job_cover::BEFORE_REACH_JOB_RECHECK;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct ResetGate;
    impl Drop for ResetGate {
        fn drop(&mut self) {
            BEFORE_REACH_JOB_RECHECK.with(|gate| {
                gate.borrow_mut().take();
            });
        }
    }

    let turn = running(failing_turn_on("antigravity").await).await;
    track_activity(&turn);
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &turn.failed_run_id, true, false, true)
        .await
        .unwrap();
    let owned = &turn.runtime.owned;
    let (live, _) = process::inspect(std::process::id()).unwrap();
    owned
        .provider_process_tracking
        .write()
        .agent_covered
        .entry(turn.failed_run_id.clone())
        .or_default()
        .push(live.clone());

    let (reach_id, existing_job) = turn
        .runtime
        .cover_kernel_access_job(
            &live,
            None,
            &CoverKernelAccessJobRequest {
                name: "existing-job".into(),
            },
        )
        .expect("first scheduled job cover succeeds while run is live");
    assert_eq!(reach_id, format!("reach:{}", turn.failed_run_id));
    let existing_file = PathBuf::from(&existing_job.file);
    assert!(existing_file.is_file());
    let existing_token = std::fs::read_to_string(&existing_file)
        .unwrap()
        .trim()
        .to_owned();
    let existing_digest = sha256_token(&existing_token);

    let other_session_id = turn.session_id.clone();
    turn.runtime
        .with_app_side_effect(move |app| {
            let other_agent = crate::app::KernelSessionService::new(app).spawn_agent(
                crate::agent::CreateAgentRequest::new(&other_session_id, "antigravity"),
            )?;
            let other_request = crate::provider::LaunchProviderRequest::new(
                &other_session_id,
                "antigravity",
                "antigravity",
                "default",
                "primary-model",
            )
            .with_agent_id(other_agent.id());
            let mut other_run = crate::provider::RuntimeProviderRun::new(
                "other-run",
                &other_request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::External,
                    process_label: "test-other".to_string(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: std::collections::BTreeMap::new(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: Some("test-other-runtime".to_string()),
                },
            );
            other_run.mark_running();
            app.providers_mut().insert_run_for_test(other_run);
            Ok::<_, crate::error::DaemonError>(())
        })
        .await
        .unwrap();
    assert!(
        turn.runtime.reach_caller_for_run("other-run").is_ok(),
        "second run must be a real live reach caller so sweep_reach_covered_jobs keeps it"
    );

    let other_file = turn.worktree.join("row2657-race-other-run.token");
    std::fs::write(&other_file, b"other-run-secret").unwrap();
    let grant_ended = {
        let mut access = owned.kernel_access.lock().unwrap();
        access.reach_covered_jobs.insert(
            "other-run".into(),
            vec![CoveredJobRecord {
                job_id: "job-other-race".into(),
                name: "other-race-job".into(),
                sha256: [0x99; 32],
                file: other_file.clone(),
            }],
        );
        access.grant_ended.clone()
    };
    let waiter = grant_ended.notified();
    tokio::pin!(waiter);
    waiter.as_mut().enable();

    let racing_file: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let racing_file_in_hook = Arc::clone(&racing_file);
    let owned_in_hook = turn.runtime.owned.clone();
    let other_file_in_hook = other_file.clone();
    let session_id = turn.session_id.clone();
    let run_id = turn.failed_run_id.clone();
    let _reset_gate = ResetGate;
    BEFORE_REACH_JOB_RECHECK.with(move |gate| {
        *gate.borrow_mut() = Some(Box::new(move || {
            let captured = {
                let access = owned_in_hook.kernel_access.lock().unwrap();
                assert!(
                    access.reach_covered_jobs.contains_key("other-run")
                        && other_file_in_hook.is_file(),
                    "sweep before recheck must leave the real live second run intact"
                );
                access
                    .reach_covered_jobs
                    .get(&run_id)
                    .and_then(|jobs| jobs.iter().find(|job| job.name == "racing-job"))
                    .map(|job| job.file.clone())
                    .expect("second cover request inserted racing-job before recheck")
            };
            assert!(captured.is_file());
            *racing_file_in_hook.lock().unwrap() = Some(captured);
            owned_in_hook
                .provider_store
                .terminate_run_provider_only(&session_id, &run_id)
                .expect("run ends between the two reach checks");
        }));
    });

    let err = turn
        .runtime
        .cover_kernel_access_job(
            &live,
            None,
            &CoverKernelAccessJobRequest {
                name: "racing-job".into(),
            },
        )
        .expect_err("second cover request must fail once run ended before recheck");
    assert_eq!(Refusal::exact(&err), Some(Refusal::Ended));

    let captured_racing_file = racing_file
        .lock()
        .unwrap()
        .clone()
        .expect("recheck hook must run");
    assert!(
        !existing_file.exists(),
        "first covered job file must be removed when concurrent cover observes ended run"
    );
    assert!(
        !captured_racing_file.exists(),
        "second covered job file must be removed when concurrent cover observes ended run"
    );
    {
        let access = owned.kernel_access.lock().unwrap();
        assert!(!access.reach_covered_jobs.contains_key(&turn.failed_run_id));
        assert_eq!(
            access.ended_job_refusal(&existing_digest),
            Some(Refusal::EndedHolderExited),
            "first job must retain EndedHolderExited refusal reason"
        );
        assert!(
            access.reach_covered_jobs.contains_key("other-run"),
            "unrelated run's covered jobs must remain untouched"
        );
    }
    assert!(
        other_file.is_file(),
        "unrelated run's token file must remain intact"
    );
    tokio::time::timeout(Duration::from_millis(50), waiter)
        .await
        .expect("retiring existing job on cover recheck must wake grant_ended waiters");
}

#[tokio::test]
async fn row2983_a_process_that_accepted_a_steer_keeps_the_turn_until_it_finishes() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    for effort in [true, false] {
        let turn = running_turn().await;
        let store = &turn.runtime.owned.durable_state_store;
        let mut event = occurrence(
            &turn.session_id,
            &turn.agent_id,
            "sender",
            "urgent",
            "message",
            serde_json::json!({"message":"STEER_OK"}),
        );
        event.urgent = true;
        let Outcome::Event(row) = store.agent_lifecycle(Operation::Occur(event)).unwrap() else {
            panic!("no message")
        };
        store
            .agent_lifecycle(Operation::Attempt {
                room: turn.session_id.clone(),
                agent: turn.agent_id.clone(),
                sequence: row.sequence,
                prompt: row.transport_prompt_id(false),
                target: Some(turn.prompt_id.clone()),
                run: Some(turn.failed_run_id.clone()),
                now: crate::session::unix_epoch_ms(),
                work: None,
                through: 0,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Receipt {
                room: turn.session_id.clone(),
                agent: turn.agent_id.clone(),
                sequence: row.sequence,
                state: "accepted".into(),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        if effort {
            turn.runtime
                .update_agent_profile(
                    &turn.session_id,
                    &turn.agent_id,
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    None,
                    None,
                    None,
                    Some(Some("high".into())),
                )
                .await
                .unwrap();
        } else {
            change_model(&turn, NEXT_MODEL).await;
        }
        assert!(turn.live_run().unwrap().settings_stale());
        assert!(
            !turn
                .runtime
                .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
                .await
                .unwrap(),
            "a continuation would lose STEER_OK"
        );
        assert_eq!(turn.live_run().unwrap().id(), turn.failed_run_id);
    }
}

#[tokio::test]
async fn running_turn_account_change_between_unnamed_accounts_marks_run_stale_and_swaps() {
    let turn = running_turn().await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    // Both "acct-a" and "acct-b" are unnamed profiles whose shown label falls back to the provider
    // display name ("dev-stub"). Changing between them during a running turn must still mark the
    // run stale, swap to the new account at the step boundary, and announce the change plainly.
    let (agent, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            owner,
            None,
            Some("acct-b".to_string()),
            None,
            None,
            None,
            crate::runtime::state::agent_settings_change::SettingsContext::person(),
        )
        .await
        .expect("running agent accepts account switch");
    assert_eq!(agent.provider_account_profile(), "acct-b");
    assert_eq!(applies, crate::local::SettingsApplies::AtStepBoundary);
    assert!(
        turn.live_run()
            .expect("old run stays live")
            .settings_stale(),
        "running process must be marked stale when raw account id changes"
    );

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
        .await
        .expect("swap should succeed");
    assert!(swapped);
    let new_run = turn.live_run().expect("replacement run is live");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.account_profile(), "acct-b");
    let notices = turn.notices();
    assert!(
        notices
            .iter()
            .any(|line| line == "Account changed by you, continuing."),
        "same-label account switch must announce plainly without repeating provider name or id: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .all(|line| !line.contains("acct-b") && !line.contains("dev-stub")),
        "notice must never leak internal id or repeated provider name: {notices:?}"
    );
    let events = settings_events(&turn);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["changes"][0]["field"], "account");
}

#[tokio::test]
async fn running_turn_same_named_accounts_marks_run_stale_and_cancels_on_revert() {
    crate::test_support::isolated_env_test!();

    let turn = running(failing_turn_on("claude-headless").await).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let first = turn
        .runtime
        .owned
        .provider_account_profiles
        .create_managed(owner, "claude", "Claude")
        .expect("first managed claude account")
        .profile_id;
    // In the product, `ensure_unique_label` refuses duplicate labels created locally on one
    // kernel, but transferring a remote account (`materialize_replica`,
    // account_profile.rs:4425-4478) keeps the source label without calling
    // `ensure_unique_label`, so a local "Claude" account and a transferred "Claude" account
    // coexist on the same provider with identical shown names.
    let second = turn
        .runtime
        .owned
        .provider_account_profiles
        .materialize_replica(
            owner,
            &crate::account_profile::ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: owner.to_string(),
                    provider: "claude".to_string(),
                    profile_id: "claude-transferred-2".to_string(),
                    label: "Claude".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                    relative_path: ".credentials.json".to_string(),
                    contents_base64: "e30=".to_string(),
                }],
                generated_at_ms: crate::session::unix_epoch_ms(),
            },
        )
        .expect("second transferred claude account with same display label")
        .profile_id;
    turn.runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &turn.agent_id,
            "claude-headless",
            Some("claude-haiku-5-5".to_string()),
            Some("high".to_string()),
            Some(first.clone()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("pin initial agent to first claude account");
    assert_ne!(first, second);
    let initial_agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(
        turn.runtime.owned.account_label(&initial_agent, &first),
        "Claude"
    );
    assert_eq!(
        turn.runtime.owned.account_label(&initial_agent, &second),
        "Claude"
    );
    let current_model = initial_agent.model().map(str::to_string);
    let models: Vec<&str> = current_model
        .as_deref()
        .into_iter()
        .chain(["haiku"])
        .collect();
    for profile_id in [&first, &second] {
        crate::test_support::seed_account_models(
            &turn.runtime.owned.provider_catalog_projection,
            owner,
            "claude",
            profile_id,
            &models,
        );
    }

    // Switch A ("Claude") -> B ("Claude") during a running turn.
    let (updated, applies) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            owner,
            Some("claude-headless".to_string()),
            Some(second.clone()),
            current_model.clone(),
            None,
            None,
            crate::runtime::state::agent_settings_change::SettingsContext::person(),
        )
        .await
        .expect("running claude agent accepts switch to same-named account");
    assert_eq!(updated.provider_account_profile(), second);
    assert_ne!(
        applies,
        crate::local::SettingsApplies::Now,
        "switching between two same-named accounts during a running turn must not apply Now"
    );
    assert!(
        turn.live_run()
            .expect("old run stays live")
            .settings_stale(),
        "old run must be marked stale"
    );
    let notices = turn.notices();
    assert!(
        notices.iter().all(|line| {
            !line.contains(&first)
                && !line.contains(&second)
                && !line.contains("Claude to Claude")
                && !line.contains("to Claude")
        }),
        "person must never see raw ids or repeated Claude name: {notices:?}"
    );
    if applies == crate::local::SettingsApplies::AtTurnEnd {
        assert!(
            notices
                .iter()
                .any(|line| line == "Account changes by you when this turn ends."),
            "deferred same-named account change must say only that the account changes: {notices:?}"
        );
    }

    // Switching back B ("Claude") -> A ("Claude") before swap cancels the pending notice.
    let (reverted, _) = turn
        .runtime
        .update_agent_profile_as(
            &turn.session_id,
            &turn.agent_id,
            owner,
            Some("claude-headless".to_string()),
            Some(first.clone()),
            current_model,
            None,
            None,
            crate::runtime::state::agent_settings_change::SettingsContext::person(),
        )
        .await
        .expect("reverting back to original account succeeds");
    assert_eq!(reverted.provider_account_profile(), first);
    let remaining = turn
        .runtime
        .owned
        .pending_settings_notices
        .take(&turn.session_id, &turn.agent_id)
        .map(|(changes, _)| changes)
        .unwrap_or_default();
    assert!(
        remaining.is_empty(),
        "A -> B -> A must cancel pending notice by raw account id, got {remaining:?}"
    );
}

#[tokio::test]
async fn row3419_claude_account_mode_change_mid_turn_finishes_old_mode_and_starts_queued_in_new_mode(
) {
    crate::test_support::isolated_env_test!();

    let stub_dir = crate::test_support::TestTempDir::new("row3419-claude-midturn-bin");
    let stub_bin = stub_dir.path().join("claude");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(
            &stub_bin,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"claude 2.1.114\"; exit 0; fi\nwhile IFS= read -r _line; do :; done\n",
        )
        .expect("write claude stand-in");
        let mut perms = std::fs::metadata(&stub_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub_bin, perms).unwrap();
    }
    std::env::set_var("CHARIOX_CLAUDE_BIN", &stub_bin);

    let turn = running(failing_turn_on("claude-headless").await).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let account = turn
        .runtime
        .owned
        .provider_account_profiles
        .materialize_replica(
            owner,
            &crate::account_profile::ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: owner.to_string(),
                    provider: "claude".to_string(),
                    profile_id: "claude-row3419-work".to_string(),
                    label: "Work".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                    relative_path: ".credentials.json".to_string(),
                    // {"claudeAiOauth":{"refreshToken":"test-refresh-token"}}
                    contents_base64:
                        "eyJjbGF1ZGVBaU9hdXRoIjp7InJlZnJlc2hUb2tlbiI6InRlc3QtcmVmcmVzaC10b2tlbiJ9fQ=="
                            .to_string(),
                }],
                generated_at_ms: crate::session::unix_epoch_ms(),
            },
        )
        .expect("materialize signed-in claude account");
    let account = turn
        .runtime
        .owned
        .provider_account_profiles
        .update_observation(
            owner,
            "claude",
            &account.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            Some("work@example.com".to_string()),
            None,
            None,
            None,
        )
        .expect("mark managed claude account authenticated");
    assert_eq!(account.claude_mode, None);
    let account = turn
        .runtime
        .set_provider_account_claude_mode(
            owner,
            crate::local::api::SetProviderAccountClaudeModeRequest {
                provider: "claude".to_string(),
                account_profile: account.profile_id.clone(),
                claude_mode: crate::account_profile::ClaudeAccountMode::Interactive,
                everywhere: false,
            },
        )
        .await
        .expect("set initial claude account mode to interactive");
    assert_eq!(
        account.claude_mode,
        Some(crate::account_profile::ClaudeAccountMode::Interactive)
    );
    let resume = crate::provider::ProviderResumeState::from_claude_session_id(
        "sess-row3419-midturn".to_string(),
    );
    turn.runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &turn.agent_id,
            "claude-headless",
            Some("claude-sonnet-5-5".to_string()),
            Some("high".to_string()),
            Some(account.profile_id.clone()),
            resume,
        )
        .expect("pin agent to claude account");
    // Align the running claude-headless run with the managed account.
    turn.runtime
        .with_app_side_effect(|app| {
            let req = crate::provider::LaunchProviderRequest::new(
                &turn.session_id,
                "claude",
                "claude-headless",
                &account.profile_id,
                "claude-sonnet-5-5",
            )
            .with_agent_id(&turn.agent_id);
            let mut run = crate::provider::RuntimeProviderRun::new(
                &turn.failed_run_id,
                &req,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::External,
                    process_label: "test-claude-interactive".to_string(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: std::collections::BTreeMap::new(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: Some("test-claude-interactive-runtime".to_string()),
                },
            );
            run.mark_running();
            app.providers_mut().insert_run_for_test(run);
        })
        .await;

    turn.queue_follow_up().await;

    // Flip the account to Standard while the Interactive turn is running and a follow-up is queued.
    let updated_account = turn
        .runtime
        .set_provider_account_claude_mode(
            owner,
            crate::local::api::SetProviderAccountClaudeModeRequest {
                provider: "claude".to_string(),
                account_profile: account.profile_id.clone(),
                claude_mode: crate::account_profile::ClaudeAccountMode::Standard,
                everywhere: false,
            },
        )
        .await
        .expect("switch claude account mode to standard");
    assert_eq!(
        updated_account.claude_mode,
        Some(crate::account_profile::ClaudeAccountMode::Standard)
    );

    // Running turn stays in the old mode (Interactive / claude-headless), untouched, and mid-turn
    // step swap refuses to interrupt it.
    let live_before = turn.live_run().expect("running turn stays live");
    assert_eq!(live_before.id(), turn.failed_run_id);
    assert_eq!(live_before.provider(), "claude-headless");
    assert!(live_before.settings_stale());
    assert!(
        !turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.failed_run_id)
            .await
            .expect("mid-turn swap check succeeds"),
        "a Claude account mode change must never swap a running turn mid-turn"
    );

    // Finish the running turn; the queued follow-up starts once on a fresh Standard run with
    // the conversation's claude_session_id preserved.
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let queued = turn
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session, &turn.agent_id)
        .expect("follow-up prompt is queued");
    let completion = turn
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &turn.session_id,
            &turn.agent_id,
            Some(&turn.failed_run_id),
            &queued,
            Some(&turn.prompt_id),
        )
        .await
        .expect("completion succeeds")
        .expect("active prompt completed");
    let started_next = completion.completion.started_next.unwrap_or_else(|| {
        panic!(
            "queued prompt did not start on new standard run; live_run={:?}, notices={:?}",
            turn.live_run(),
            turn.notices()
        )
    });
    assert_eq!(started_next.prompt(), "implement that solution");

    // Queue is drained (sent once, nothing duplicated).
    let session_after = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        turn.runtime
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session_after, &turn.agent_id)
            .is_none(),
        "queued follow-up must be started once and not duplicated"
    );

    // Old Interactive run ended; replacement run is Standard (claude-p).
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run().expect("replacement standard run is live");
    assert_ne!(new_run.id(), turn.failed_run_id);
    assert_eq!(new_run.provider(), "claude-p");

    // Whole conversation resume state is preserved across the mode switch.
    let agent_after = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(
        agent_after.provider_resume_state().claude_session_id(),
        Some("sess-row3419-midturn")
    );

    // Flipping back to Interactive resolves the next Chariox launch to claude-headless while
    // leaving non-Chariox direct launches (`chariox claude`) untouched.
    turn.runtime
        .set_provider_account_claude_mode(
            owner,
            crate::local::api::SetProviderAccountClaudeModeRequest {
                provider: "claude".to_string(),
                account_profile: account.profile_id.clone(),
                claude_mode: crate::account_profile::ClaudeAccountMode::Interactive,
                everywhere: false,
            },
        )
        .await
        .expect("switch claude account mode back to interactive");
    let chariox_request = crate::provider::LaunchProviderRequest::new(
        &turn.session_id,
        "claude",
        "claude-p",
        &account.profile_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&turn.agent_id);
    let prepared_chariox = turn
        .runtime
        .owned
        .prepare_provider_launch_request_without_account_credentials(chariox_request, String::new())
        .expect("prepare chariox interactive launch");
    assert_eq!(prepared_chariox.provider, "claude-headless");

    let direct_request = crate::provider::LaunchProviderRequest::new(
        &turn.session_id,
        "claude",
        "claude-p",
        &account.profile_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&turn.agent_id)
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let prepared_direct = turn
        .runtime
        .owned
        .prepare_provider_launch_request_without_account_credentials(direct_request, String::new())
        .expect("prepare direct non-chariox launch");
    assert_eq!(
        prepared_direct.provider, "claude-p",
        "chariox claude (non-Chariox client interface) must not be rewritten by account mode"
    );
}

#[tokio::test]
async fn row3419_cloud_enrolled_owner_resolves_local_account_claude_mode() {
    crate::test_support::isolated_env_test!();

    const CLOUD_OWNER: &str = "cloud-user-row3419";
    let mut config = crate::config::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: CLOUD_OWNER.to_string(),
        realm_id: "realm-row3419".to_string(),
        ..Default::default()
    });
    let worktree = crate::test_support::TestWorktree::new("row3419-cloud-owner");
    let mut app = super::DaemonApp::bootstrap(config).expect("bootstrap cloud-enrolled daemon");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_owner_user_id(CLOUD_OWNER)
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: "claude-p".into(),
                    ..Default::default()
                }),
        )
        .expect("create cloud-owned session");
    let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());
    let app = super::Arc::new(super::Mutex::new(app));
    let runtime = super::owned_runtime_state(&app).await;

    // On a Cloud-enrolled kernel, accounts live under "local" while Cloud-created agents carry
    // `agent.owner_user_id() == CLOUD_OWNER`.
    let account = runtime
        .owned
        .provider_account_profiles
        .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Work")
        .expect("create local claude account");
    let updated = runtime
        .set_provider_account_claude_mode(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::api::SetProviderAccountClaudeModeRequest {
                provider: "claude".to_string(),
                account_profile: account.profile_id.clone(),
                claude_mode: crate::account_profile::ClaudeAccountMode::Interactive,
                everywhere: false,
            },
        )
        .await
        .expect("set local claude account to interactive");
    assert_eq!(
        updated.claude_mode,
        Some(crate::account_profile::ClaudeAccountMode::Interactive)
    );
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "claude-p",
            Some("claude-sonnet-5-5".to_string()),
            Some("high".to_string()),
            Some(account.profile_id.clone()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("pin cloud-owned agent to local account");

    let agent_now = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(agent_now.owner_user_id(), CLOUD_OWNER);

    // 1. mark_claude_account_runs_settings_stale must mark a Cloud agent's claude-p run stale
    // when the "local" account is Interactive, and must NOT falsely stale a claude-headless run.
    let insert_run = |run_id: &str, provider: &str| {
        let req = crate::provider::LaunchProviderRequest::new(
            &session_id,
            "claude",
            provider,
            &account.profile_id,
            "claude-sonnet-5-5",
        )
        .with_agent_id(&agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            run_id,
            &req,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: format!("test-{provider}"),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some(format!("test-{provider}-runtime")),
            },
        );
        run.mark_running();
        run
    };

    let standard_run = insert_run("cloud-run-standard", "claude-p");
    runtime
        .with_app_side_effect(|app| {
            app.providers_mut()
                .insert_run_for_test(standard_run.clone())
        })
        .await;
    runtime.mark_claude_account_runs_settings_stale(
        &account.profile_id,
        crate::account_profile::ClaudeAccountMode::Interactive,
    );
    let standard_after = runtime
        .owned
        .provider_store
        .get_run("cloud-run-standard")
        .unwrap();
    assert!(
        standard_after.settings_stale(),
        "Cloud-owned claude-p run must be marked stale when local account is Interactive"
    );
    // 2. run_eligible_for_mid_turn_settings_swap must refuse swapping the mismatched claude-p run.
    assert!(
        !runtime
            .owned
            .run_eligible_for_mid_turn_settings_swap(&standard_after, &agent_now),
        "Cloud-owned claude-p run must not swap mid-turn for an Interactive mode change"
    );

    // Replace with a matching claude-headless run: mark_claude_account_runs_settings_stale must NOT
    // falsely stale it.
    let interactive_run = insert_run("cloud-run-interactive", "claude-headless");
    runtime
        .with_app_side_effect(|app| {
            let _ = app
                .providers_mut()
                .mark_run_ended_provider_only(&session_id, "cloud-run-standard");
            app.providers_mut()
                .insert_run_for_test(interactive_run.clone());
        })
        .await;
    runtime.mark_claude_account_runs_settings_stale(
        &account.profile_id,
        crate::account_profile::ClaudeAccountMode::Interactive,
    );
    let interactive_after = runtime
        .owned
        .provider_store
        .get_run("cloud-run-interactive")
        .unwrap();
    assert!(
        !interactive_after.settings_stale(),
        "Cloud-owned claude-headless run matching Interactive account must not be falsely staled"
    );
}
