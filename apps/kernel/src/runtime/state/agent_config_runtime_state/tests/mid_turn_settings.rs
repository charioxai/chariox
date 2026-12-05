//! Settings changed while a turn runs: the provider's process takes them at the next finished
//! step and the same turn goes on in a new one.

use super::automatic_substitutes::{failing_task_turn_on, failing_turn_on, FailingTurn};
use crate::provider::ProviderRunState;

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
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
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
async fn a_provider_change_that_waits_for_turn_end_survives_the_old_runs_output() {
    assert_deferred_provider_change(false).await;
}

#[tokio::test]
async fn a_deferred_provider_change_takes_effect_after_cancellation() {
    assert_deferred_provider_change(true).await;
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
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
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
    .expect("an at-turn-end change answers at once")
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

/// Row 814: discovering an account's model list can take many seconds. A change that waits for
/// the turn end never waits for it: with no list held yet it is refused at once, the discovery it
/// started publishes the list, and the same change is then recorded and applied at turn end.
#[tokio::test]
async fn an_at_turn_end_model_change_never_waits_for_model_discovery() {
    crate::test_support::isolated_env_test!();
    // A Claude that returns no model metadata: discovery answers with the offline list.
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let turn = running(failing_turn_on("claude").await).await;
    let key = default_account_catalog_key(&turn, "claude");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    // Discovery of this account cannot finish until the test releases it.
    let discovering = projection.lock_load(&key).await;

    let refusal = change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL)
        .await
        .expect_err("no model list is held yet");
    assert!(
        refusal.to_string().contains("is still loading"),
        "{refusal}"
    );
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some("primary-model"));
    assert!(agent.pending_profile().is_none());

    drop(discovering);
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            let seen = projection.change_sequence();
            if projection.cached_scoped(&key).is_some() {
                break;
            }
            projection.wait_for_change_after(seen).await;
        }
    })
    .await
    .expect("the discovery the refused change started publishes the list");

    let (agent, applies) = change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL)
        .await
        .expect("the change is recorded");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_eq!(
        agent.pending_profile().unwrap().model.as_deref(),
        Some(OFFLINE_CLAUDE_MODEL)
    );
    assert_applied_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL).await;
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

/// Row 814 review: discovery that fails ends; a change for the turn end retried after that is
/// told why, not to wait for a list that is not coming.
#[tokio::test]
async fn an_at_turn_end_change_shows_why_model_discovery_failed() {
    crate::test_support::isolated_env_test!();
    // No Codex is installed, so every discovery of the Codex list fails.
    std::env::set_var(
        "CHARIOX_CODEX_BIN",
        std::env::temp_dir().join("chariox-no-codex-814"),
    );
    let turn = running(failing_turn_on("codex").await).await;
    let key = default_account_catalog_key(&turn, "codex");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();

    let refusal = change_model_at_turn_end(&turn, NEXT_MODEL)
        .await
        .expect_err("no model list is held yet");
    assert!(
        refusal.to_string().contains("is still loading"),
        "{refusal}"
    );
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while projection.load_failure(&key).is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the discovery the refused change started ends");

    let refusal = change_model_at_turn_end(&turn, NEXT_MODEL)
        .await
        .expect_err("the Codex list cannot be read");
    let message = refusal.to_string();
    assert!(!message.contains("is still loading"), "{message}");
    assert!(message.contains("could not be read"), "{message}");
    let failure = projection.load_failure(&key).expect("the failure is kept");
    assert!(message.contains(&failure), "{message} lacks {failure}");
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
    .expect("an at-turn-end change answers at once")
}

/// Row 814 review: clearing a running Codex agent's effort for the turn end gives it the variant
/// its model's list prefers. With no list held yet the change is refused until there is one, not
/// recorded without that variant: what the clear settles on never depends on the list being held.
#[tokio::test]
async fn clearing_effort_at_turn_end_resolves_the_same_with_a_cold_or_a_held_model_list() {
    crate::test_support::isolated_env_test!();
    clearing_effort_resolves_the_same_with_a_cold_or_a_held_model_list(None).await;
}

/// A blank effort is a clear, so it waits for a held list like `--clear-effort`.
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

    let refusal = clear_effort_at_turn_end(&turn, effort.clone())
        .await
        .expect_err("with no model list held, the variant cannot be chosen yet");
    assert!(
        refusal.to_string().contains("run the command again"),
        "{refusal}"
    );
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

    let (agent, applies) = clear_effort_at_turn_end(&turn, effort)
        .await
        .expect("with the list held, the change is recorded");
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
    drop(discovering);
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

/// Row 814: `--at-turn-end` must remain cheap even when the target agent happens to be idle,
/// refusing immediately while model discovery is still running instead of blocking on it.
#[tokio::test]
async fn an_idle_agent_at_turn_end_change_never_waits_for_model_discovery() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let turn = idle_turn_on("claude").await;
    let key = default_account_catalog_key(&turn, "claude");
    let projection = turn.runtime.owned.provider_catalog_projection.clone();
    let discovering = projection.lock_load(&key).await;

    let refusal = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL),
    )
    .await
    .expect("idle --at-turn-end must not block on model discovery")
    .expect_err("no model list is held yet");
    assert!(
        refusal.to_string().contains("is still loading"),
        "{refusal}"
    );
    drop(discovering);

    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            let seen = projection.change_sequence();
            if projection.cached_scoped(&key).is_some() {
                break;
            }
            projection.wait_for_change_after(seen).await;
        }
    })
    .await
    .expect("background discovery publishes the held model list");

    let (agent, applies) = change_model_at_turn_end(&turn, OFFLINE_CLAUDE_MODEL)
        .await
        .expect("with the list held, idle --at-turn-end applies immediately");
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
