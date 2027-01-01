// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2231: a waiting agent (`chariox.events.yield`) takes profile changes (provider, account,
//! model) immediately through the existing idle-agent settings-change mechanism without treating
//! its kernel `chariox.wait` row as a running provider background command.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, ExecutionState, WakeEnd,
};
use crate::provider::{LaunchProviderRequest, ProviderRunState};
use crate::runtime::state::agent_settings_change::SettingsContext;
use crate::runtime::state::wake_driver::{
    Cancel, Liveness, Recovery, WakeDriver, WakeOccurrence, WakeSink,
};

const WAKE_KIND: &str = "row2231-test-source";

struct TestWakeDriver {
    sink: WakeSink,
}

impl WakeDriver for TestWakeDriver {
    fn kind(&self) -> &'static str {
        WAKE_KIND
    }

    fn arm(&self, wake: &AgentWake) -> Result<(), DaemonError> {
        self.sink.verified(&wake.id)
    }

    fn cancel(&self, _wake: &AgentWake) -> Result<Cancel, DaemonError> {
        Ok(Cancel::Done)
    }

    fn recover(&self, _wake: &AgentWake) -> Recovery {
        Recovery::Reattached
    }

    fn liveness(&self, _wake: &AgentWake) -> Liveness {
        Liveness::Live
    }
}

struct WaitingAgentRig {
    config: crate::config::DaemonConfig,
    app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    _driver: Arc<TestWakeDriver>,
    session_id: String,
    agent_id: String,
    initial_run_id: String,
    _initial_prompt_id: String,
    task: AgentTaskExecution,
    wake: AgentWake,
    codex_account: String,
    _worktree: crate::test_support::TestWorktree,
}

impl WaitingAgentRig {
    async fn start(
        name: &str,
        initial_provider: &str,
        initial_account: Option<&str>,
        initial_model: &str,
        marker: &str,
    ) -> Self {
        let worktree = crate::test_support::TestWorktree::new(name);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.user_config.state.path =
            Some(worktree.path().join("state.db").display().to_string());
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;

        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("authenticated daemon bootstrap should succeed");
        let codex_account = app
            .provider_account_profile_registry()
            .get(owner, "codex", "default")
            .expect("authenticated codex account")
            .profile_id;
        let resolved_initial_account = initial_account
            .map(str::to_string)
            .unwrap_or_else(|| codex_account.clone());

        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                worktree
                    .session_request()
                    .with_owner_user_id(owner)
                    .with_agent_defaults(
                        crate::session::SessionAgentDefaults::new(initial_provider)
                            .with_account_profile(&resolved_initial_account)
                            .with_model(initial_model),
                    ),
            )
            .expect("session should be created");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();

        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    &session_id,
                    "dev-stub",
                    initial_provider,
                    &resolved_initial_account,
                    initial_model,
                )
                .with_agent_id(&agent_id),
            )
            .expect("initial provider run should launch");
        let initial_run_id = run.id().to_string();
        app.update_provider_run_projection(run.clone());

        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &session_id,
                "row2231-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should join session");
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                &session_id,
                attachment.id(),
                Some(&agent_id),
                &format!("Remember conversation marker {marker} and wait for the source."),
                Vec::new(),
            )
            .expect("initial prompt should start")
        else {
            panic!("initial prompt must start immediately");
        };
        let initial_prompt_id = prompt.id().to_string();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let driver = Arc::new(TestWakeDriver {
            sink: runtime.wake_sink(WAKE_KIND),
        });
        runtime.register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);

        runtime
            .owned
            .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: prompt.clone(),
                force_queue: false,
                refresh_projection: false,
            })
            .expect("initial prompt task should admit");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &initial_prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(initial_run_id.clone()),
                None,
            )
            .expect("initial prompt delivery should be marked");

        // Record Turn 1 assistant output so conversation carry-over is provable on the next run.
        runtime
            .owned
            .operational_history_store
            .append_transcript(
                &crate::history::SessionHistoryEntry::provider_output(
                    &session_id,
                    &initial_run_id,
                    Some(&agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    None,
                    format!("Acknowledged {marker}; yielding for the wake source."),
                ),
                crate::history::HistoryEventTurnContext::default(),
            )
            .expect("turn 1 assistant output should persist");

        let task = runtime
            .owned
            .durable_state_store
            .agent_turn_task(&session_id, &agent_id, &initial_prompt_id)
            .expect("task query should succeed")
            .expect("admitted prompt must create a durable task");
        let wake_id = format!("wake-{name}");
        let mut wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": wake_id,
            "task_id": task.task_id,
            "room_id": session_id,
            "agent_id": agent_id,
            "registration_id": format!("completion-{wake_id}"),
            "kind": WAKE_KIND,
            "label": "row2231 test source",
            "state": "starting",
            "created_at_ms": crate::session::unix_epoch_ms(),
            "verified_at_ms": null,
            "next_due_ms": null,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .unwrap();
        runtime
            .arm_wake_source(&task, &wake)
            .expect("wake source should arm");
        wake = runtime
            .owned
            .durable_state_store
            .agent_wake(&wake.id)
            .unwrap()
            .expect("armed wake should exist");

        // Call the real `chariox.events.yield` runtime tool with the run's MCP auth token.
        let token = runtime
            .owned
            .provider_store
            .get_run(&initial_run_id)
            .expect("initial run exists")
            .runtime_mcp_auth_token()
            .expect("initial run has runtime MCP auth token")
            .to_string();
        let yield_result = runtime
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "chariox.events.yield",
                serde_json::json!({
                    "work_id": task.task_id,
                    "origin_prompt_id": task.prompt_id,
                    "registration_ids": [wake.registration_id],
                    "inbox_cursor": 0,
                    "deadline_ms": crate::session::unix_epoch_ms() + 60_000,
                    "reason": "Waiting for external wake",
                }),
            )
            .await
            .expect("chariox.events.yield must succeed");
        assert_eq!(yield_result.payload["yield_requested"], true);

        Self {
            config,
            app,
            runtime,
            _driver: driver,
            session_id,
            agent_id,
            initial_run_id,
            _initial_prompt_id: initial_prompt_id,
            task,
            wake,
            codex_account,
            _worktree: worktree,
        }
    }

    async fn settle_turn_into_wait(&self) {
        self.runtime
            .settle_owned_provider_prompt(&self.session_id, &self.initial_run_id, true, false, true)
            .await
            .expect("turn 1 must settle cleanly into Waiting");
        let task = self
            .runtime
            .owned
            .durable_state_store
            .agent_task(&self.task.task_id)
            .unwrap()
            .expect("task exists");
        assert_eq!(task.state, ExecutionState::Waiting);
        let wait_row = self.latest_wait_row().expect("chariox.wait row must exist");
        assert_eq!(wait_row["tool"], "chariox.wait");
        assert_eq!(wait_row["status"], "running");
        assert_eq!(wait_row["background"], true);
        assert!(wait_row["finished_at_ms"].is_null());
    }

    fn latest_wait_row(&self) -> Option<serde_json::Value> {
        self.runtime
            .owned
            .latest_kernel_tool_row(&self.session_id, &self.agent_id, "wait:")
            .map(|(_, _, row)| row)
    }

    fn notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .terminal_stream
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .collect()
    }

    async fn change_profile(
        &self,
        provider: &str,
        account: &str,
        model: &str,
        at_turn_end: bool,
    ) -> (crate::agent::AgentInstance, crate::local::SettingsApplies) {
        let mut context = SettingsContext::person();
        context.at_turn_end = at_turn_end;
        self.runtime
            .update_agent_profile_as(
                &self.session_id,
                &self.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                Some(provider.to_string()),
                Some(account.to_string()),
                Some(model.to_string()),
                None,
                None,
                context,
            )
            .await
            .expect("profile update should succeed")
    }

    async fn trigger_wake_and_deliver(&self, occurrence_id: &str) {
        deliver_wake_occurrence(
            &self.runtime,
            WakeOccurrence {
                wake_id: self.wake.id.clone(),
                occurrence_id: occurrence_id.to_string(),
                kind: "output_matched".to_string(),
                payload: serde_json::json!({"result": "ready"}),
                summary: Some("ready".to_string()),
                end: Some(WakeEnd::Succeeded),
            },
        )
        .await;
    }

    fn assert_context_handoff_contains(
        runtime: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        target_run: &crate::provider::RuntimeProviderRun,
        marker: &str,
    ) {
        // Verify context handoff derivation for a fresh run on the target profile carries Turn 1.
        let probe_request = LaunchProviderRequest::new(
            session_id,
            target_run.adapter_key(),
            target_run.provider(),
            target_run.account_profile(),
            target_run.model(),
        )
        .with_agent_id(agent_id);
        let probe_run = crate::provider::RuntimeProviderRun::new(
            "handoff-probe-run",
            &probe_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "handoff-probe".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let handoff = runtime
            .owned
            .context_handoff_for_dispatch(session_id, agent_id, &probe_run, "wake-probe", false)
            .expect("context handoff lookup should succeed")
            .expect("a switched waiting agent must derive a context handoff from Turn 1");
        let rendered = handoff.render_hidden(24_000);
        assert!(
            rendered.contains(marker),
            "context handoff must carry Turn 1 marker {marker}; got:\n{rendered}"
        );
    }

    async fn cleanup_live_runs(&self) {
        let runs: Vec<String> = self
            .runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .map(|r| r.id().to_string())
            .collect();
        self.runtime
            .remove_terminated_provider_processes(runs)
            .await;
    }
}

async fn deliver_wake_occurrence(runtime: &KernelRuntimeState, occurrence: WakeOccurrence) {
    let wake_id = occurrence.wake_id.clone();
    runtime
        .wake_sink(WAKE_KIND)
        .occurred(occurrence)
        .expect("wake occurrence should enqueue");
    let sequence = runtime
        .owned
        .durable_state_store
        .agent_wake(&wake_id)
        .expect("wake lookup should succeed")
        .expect("wake should exist")
        .last_sequence
        .expect("wake occurrence should record an inbox sequence");
    // `WakeSink::occurred` spawns `schedule_wake_delivery` asynchronously. When that task is
    // already launching the replacement run, `sweep_agent_lifecycle_for_test` joins it for at most
    // `IN_FLIGHT_DELIVERY_JOIN_WAIT` (500 ms) before returning `HandedOff`. Wait directly on the
    // delivery watch channels until this wake's inbox row leaves `pending`/`submitting`.
    let mut pending_sweeps = 0usize;
    let mut submitting_waits = 0usize;
    loop {
        let state = runtime
            .owned
            .durable_state_store
            .agent_inbox_event(sequence)
            .expect("inbox event lookup should succeed")
            .expect("wake inbox event should exist")
            .0
            .state;
        match state.as_str() {
            "pending" => {
                pending_sweeps += 1;
                assert!(
                    pending_sweeps <= 4,
                    "wake inbox event {sequence} remained pending after {pending_sweeps} lifecycle sweeps"
                );
                runtime
                    .sweep_agent_lifecycle_for_test()
                    .await
                    .expect("lifecycle sweep should deliver wake");
            }
            "submitting" => {
                submitting_waits += 1;
                assert!(
                    submitting_waits <= 2,
                    "wake inbox event {sequence} remained submitting after its in-flight delivery finished"
                );
                runtime
                    .inbox_delivery_flights
                    .wait_for(sequence, std::time::Duration::from_secs(30))
                    .await;
                runtime.wait_for_inbox_deliveries_for_tests().await;
            }
            _ => break,
        }
    }
    runtime.wait_for_inbox_deliveries_for_tests().await;
}

/// 1. Agent waits (`chariox.events.yield`), settings change (provider + account + model), wait
/// ends -> old run retired immediately (without cancelling `chariox.wait`), wake launches a new
/// provider run with the new provider/account/model, carries conversation over, and closes the
/// `chariox.wait` row cleanly on wake. Also verifies that a non-wait-closing message while waiting
/// runs on the new provider/account/model rather than reusing the stale run.
#[tokio::test]
async fn waiting_agent_switches_provider_account_and_model_on_wake_with_context_handoff() {
    let rig = WaitingAgentRig::start(
        "row2231-basic-switch",
        "codex",
        None,
        "gpt-6.1-sol",
        "MARKER-BASIC-2231",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let (updated, applies) = rig
        .change_profile("dev-stub", "acct-b", "model-b", false)
        .await;
    assert_eq!(
        applies,
        crate::local::SettingsApplies::Now,
        "changing a waiting agent must apply Now, not wait for a fake background command"
    );
    assert_eq!(updated.provider(), "dev-stub");
    assert_eq!(updated.provider_account_profile(), "acct-b");
    assert_eq!(updated.model(), Some("model-b"));
    assert!(
        rig.notices()
            .iter()
            .all(|n| !n.contains("when its background command ends")),
        "must not claim a waiting agent has a running background command: {:?}",
        rig.notices()
    );

    let old_run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&rig.initial_run_id)
        .unwrap();
    assert_eq!(
        old_run.state(),
        ProviderRunState::Ended,
        "old run must be retired immediately when a waiting agent's settings change"
    );
    // Retiring the old run's background/open tool rows must NOT cancel the live kernel wait row.
    rig.runtime
        .owned
        .end_background_provider_tools_of_ended_run(&old_run);
    rig.runtime
        .owned
        .end_open_provider_tools(
            &rig.session_id,
            &rig.initial_run_id,
            &rig.agent_id,
            crate::app::ProviderToolEnding::Cancelled,
        )
        .unwrap();
    let wait_row = rig.latest_wait_row().expect("wait row still exists");
    assert_eq!(
        wait_row["status"], "running",
        "retiring the old provider run must keep the kernel wait row running: {wait_row}"
    );
    assert!(wait_row["finished_at_ms"].is_null(), "{wait_row}");

    rig.trigger_wake_and_deliver("occ-basic-1").await;

    let new_run = rig
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&rig.session_id, &rig.agent_id)
        .expect("wake must launch a replacement provider run");
    assert_ne!(new_run.id(), rig.initial_run_id);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-b");
    assert_eq!(new_run.model(), "model-b");

    WaitingAgentRig::assert_context_handoff_contains(
        &rig.runtime,
        &rig.session_id,
        &rig.agent_id,
        &new_run,
        "MARKER-BASIC-2231",
    );

    let closed_wait = rig.latest_wait_row().expect("closed wait row exists");
    assert_eq!(closed_wait["status"], "completed", "{closed_wait}");
    assert!(closed_wait["finished_at_ms"].is_u64(), "{closed_wait}");
    assert_eq!(
        closed_wait["woken_by"]["kind"], "source_completed",
        "{closed_wait}"
    );

    rig.cleanup_live_runs().await;
}

/// 2. Changed twice while waiting (`A -> B -> C`) -> wake launches on `C` with conversation
/// carried over.
#[tokio::test]
async fn waiting_agent_changed_twice_runs_wake_on_final_settings_with_handoff() {
    let rig = WaitingAgentRig::start(
        "row2231-changed-twice",
        "codex",
        None,
        "gpt-6.1-sol",
        "MARKER-TWICE-2231",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let (_, applies_b) = rig
        .change_profile("dev-stub", "acct-b", "model-b", false)
        .await;
    assert_eq!(applies_b, crate::local::SettingsApplies::Now);
    let (_, applies_c) = rig
        .change_profile("dev-stub", "acct-c", "model-c", false)
        .await;
    assert_eq!(applies_c, crate::local::SettingsApplies::Now);

    assert_eq!(
        rig.runtime
            .owned
            .provider_store
            .get_run(&rig.initial_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );

    rig.trigger_wake_and_deliver("occ-twice-1").await;

    let new_run = rig
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&rig.session_id, &rig.agent_id)
        .expect("wake must launch a run on C");
    assert_ne!(new_run.id(), rig.initial_run_id);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-c");
    assert_eq!(new_run.model(), "model-c");

    WaitingAgentRig::assert_context_handoff_contains(
        &rig.runtime,
        &rig.session_id,
        &rig.agent_id,
        &new_run,
        "MARKER-TWICE-2231",
    );

    rig.cleanup_live_runs().await;
}

/// 3. Changed back while waiting (`A -> B -> A`) -> wake launches a fresh run on `A` with
/// conversation carried over.
#[tokio::test]
async fn waiting_agent_changed_back_runs_wake_on_restored_settings_with_handoff() {
    let rig = WaitingAgentRig::start(
        "row2231-changed-back",
        "dev-stub",
        Some("acct-a"),
        "model-a",
        "MARKER-BACK-2231",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let codex_account = rig.codex_account.clone();
    let (_, applies_b) = rig
        .change_profile("codex", &codex_account, "gpt-6.1-sol", false)
        .await;
    assert_eq!(applies_b, crate::local::SettingsApplies::Now);
    assert_eq!(
        rig.runtime
            .owned
            .provider_store
            .get_run(&rig.initial_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );

    let (_, applies_back) = rig
        .change_profile("dev-stub", "acct-a", "model-a", false)
        .await;
    assert_eq!(applies_back, crate::local::SettingsApplies::Now);

    rig.trigger_wake_and_deliver("occ-back-1").await;

    let new_run = rig
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&rig.session_id, &rig.agent_id)
        .expect("wake must launch a fresh run on restored A");
    assert_ne!(new_run.id(), rig.initial_run_id);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-a");
    assert_eq!(new_run.model(), "model-a");

    WaitingAgentRig::assert_context_handoff_contains(
        &rig.runtime,
        &rig.session_id,
        &rig.agent_id,
        &new_run,
        "MARKER-BACK-2231",
    );

    rig.cleanup_live_runs().await;
}

/// 4. Changed while the turn is just ending (after `chariox.events.yield` is accepted, before Turn
/// 1 settles) — both immediate and `--at-turn-end` profile changes retire the old run at turn end
/// even though settlement writes `chariox.wait`, and the wake launches on the new settings with
/// conversation carried over.
#[tokio::test]
async fn waiting_agent_changed_while_turn_is_ending_retires_old_run_and_wakes_on_new_settings() {
    for (label, at_turn_end) in [("immediate", false), ("deferred_at_turn_end", true)] {
        let marker = format!("MARKER-ENDING-{label}-2231");
        let rig = WaitingAgentRig::start(
            &format!("row2231-ending-{label}"),
            "codex",
            None,
            "gpt-6.1-sol",
            &marker,
        )
        .await;

        // Turn 1 is still active with its accepted `chariox.events.yield` when settings change.
        let (_, applies) = rig
            .change_profile("dev-stub", "acct-end", "model-end", at_turn_end)
            .await;
        assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);

        // Now Turn 1 settles: writes `chariox.wait` AND calls `retire_stale_local_run_after_turn_end`.
        rig.settle_turn_into_wait().await;

        let agent = rig
            .runtime
            .owned
            .agent_store
            .get_agent(&rig.agent_id)
            .unwrap();
        assert!(agent.pending_profile().is_none(), "{label}");
        assert_eq!(agent.provider(), "dev-stub", "{label}");
        assert_eq!(agent.provider_account_profile(), "acct-end", "{label}");
        assert_eq!(agent.model(), Some("model-end"), "{label}");
        assert_eq!(
            rig.runtime
                .owned
                .provider_store
                .get_run(&rig.initial_run_id)
                .unwrap()
                .state(),
            ProviderRunState::Ended,
            "{label}: turn-end retirement must end the stale run despite the new chariox.wait row"
        );

        rig.trigger_wake_and_deliver(&format!("occ-ending-{label}"))
            .await;

        let new_run = rig
            .runtime
            .owned
            .provider_store
            .get_run_for_agent(&rig.session_id, &rig.agent_id)
            .expect("wake must launch a run on the new settings");
        assert_ne!(new_run.id(), rig.initial_run_id, "{label}");
        assert_eq!(new_run.provider(), "dev-stub", "{label}");
        assert_eq!(new_run.account_profile(), "acct-end", "{label}");
        assert_eq!(new_run.model(), "model-end", "{label}");

        WaitingAgentRig::assert_context_handoff_contains(
            &rig.runtime,
            &rig.session_id,
            &rig.agent_id,
            &new_run,
            &marker,
        );

        rig.cleanup_live_runs().await;
    }
}

/// 5. Kernel restarted between settings change and wake -> restarted kernel preserves the waiting
/// task, `chariox.wait` row, and updated provider/account/model, and launches the wake on the new
/// profile with Turn 1's conversation carried over.
#[tokio::test]
async fn waiting_agent_changed_then_kernel_restarted_wakes_on_new_settings_with_handoff() {
    let rig = WaitingAgentRig::start(
        "row2231-restart",
        "codex",
        None,
        "gpt-6.1-sol",
        "MARKER-RESTART-2231",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let (_, applies) = rig
        .change_profile("dev-stub", "acct-restart", "model-restart", false)
        .await;
    assert_eq!(applies, crate::local::SettingsApplies::Now);
    assert_eq!(
        rig.runtime
            .owned
            .provider_store
            .get_run(&rig.initial_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    rig.cleanup_live_runs().await;

    let config = rig.config.clone();
    let session_id = rig.session_id.clone();
    let agent_id = rig.agent_id.clone();
    let task_id = rig.task.task_id.clone();
    let wake_id = rig.wake.id.clone();
    let _worktree = rig._worktree;
    drop(rig._driver);
    drop(rig.runtime);
    drop(rig.app);

    // Cold-restart the kernel from the same durable SQLite state.
    let restarted_app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let restarted_runtime = owned_runtime_state(&restarted_app).await;
    let driver = Arc::new(TestWakeDriver {
        sink: restarted_runtime.wake_sink(WAKE_KIND),
    });
    restarted_runtime
        .register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);

    let restored_agent = restarted_runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should survive restart");
    assert_eq!(restored_agent.provider(), "dev-stub");
    assert_eq!(restored_agent.provider_account_profile(), "acct-restart");
    assert_eq!(restored_agent.model(), Some("model-restart"));
    let restored_task = restarted_runtime
        .owned
        .durable_state_store
        .agent_task(&task_id)
        .unwrap()
        .expect("waiting task should survive restart");
    assert_eq!(restored_task.state, ExecutionState::Waiting);
    let (_, _, restored_wait_row) = restarted_runtime
        .owned
        .latest_kernel_tool_row(&session_id, &agent_id, "wait:")
        .expect("chariox.wait row should survive restart");
    assert_eq!(restored_wait_row["status"], "running");

    deliver_wake_occurrence(
        &restarted_runtime,
        WakeOccurrence {
            wake_id,
            occurrence_id: "occ-after-restart".to_string(),
            kind: "output_matched".to_string(),
            payload: serde_json::json!({"result": "after-restart"}),
            summary: Some("after-restart".to_string()),
            end: Some(WakeEnd::Succeeded),
        },
    )
    .await;

    let new_run = restarted_runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("restarted kernel must launch wake on new settings");
    assert_ne!(new_run.state(), ProviderRunState::Ended);
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-restart");
    assert_eq!(new_run.model(), "model-restart");

    WaitingAgentRig::assert_context_handoff_contains(
        &restarted_runtime,
        &session_id,
        &agent_id,
        &new_run,
        "MARKER-RESTART-2231",
    );

    let (_, _, closed_wait) = restarted_runtime
        .owned
        .latest_kernel_tool_row(&session_id, &agent_id, "wait:")
        .expect("wait row should close after wake on restarted kernel");
    assert_eq!(closed_wait["status"], "completed", "{closed_wait}");

    let runs: Vec<String> = restarted_runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .map(|r| r.id().to_string())
        .collect();
    restarted_runtime
        .remove_terminated_provider_processes(runs)
        .await;
}

/// Also verify the exact failure path where a wake/message arrives while a wait is still open:
/// with the old code, `local_prompt_submission_owned_state` / `ensure_agent_provider_run` bound
/// the prompt to the old run because `chariox.wait` looked like a running background command.
#[tokio::test]
async fn waiting_agent_prompt_while_wait_still_open_runs_on_new_settings() {
    let rig = WaitingAgentRig::start(
        "row2231-open-wait-prompt",
        "codex",
        None,
        "gpt-6.1-sol",
        "MARKER-OPENWAIT-2231",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let (_, applies) = rig
        .change_profile("dev-stub", "acct-open", "model-open", false)
        .await;
    assert_eq!(applies, crate::local::SettingsApplies::Now);

    // Send a plain user/parent prompt while the wait is still open (does not close the wait).
    let attachment = rig
        .runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(&rig.session_id)
        .into_iter()
        .next()
        .expect("attachment exists");
    let submission = rig
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: rig.session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "prompt-while-waiting",
                &attachment,
                &rig.agent_id,
                "check status while waiting",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt while waiting should submit");
    let dispatch = submission
        .dispatch
        .expect("prompt while waiting must dispatch locally");
    assert_ne!(
        dispatch.provider_run_id, rig.initial_run_id,
        "prompt while waiting must not bind to the old provider run"
    );
    let new_run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&dispatch.provider_run_id)
        .expect("new run exists");
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-open");
    assert_eq!(new_run.model(), "model-open");

    // The wait row itself stays open until its wake actually arrives.
    let wait_row = rig.latest_wait_row().expect("wait row still exists");
    assert_eq!(wait_row["status"], "running", "{wait_row}");

    rig.cleanup_live_runs().await;
}

/// 7. Case without open waits: an idle agent with ZERO currently open waits (`waiting_tasks()` is
/// empty, e.g. after earlier waits finished or were cancelled while an earlier `chariox.wait` row
/// remained unclosed in the run's operational history) switches ONLY its account (same provider and
/// model). The old run must retire immediately and the next turn must launch on the new account.
#[tokio::test]
async fn idle_agent_without_open_waits_switches_account_despite_unclosed_wait_row() {
    let rig = WaitingAgentRig::start(
        "row2231-idle-no-open-waits",
        "dev-stub",
        Some("acct-a"),
        "model-same",
        "MARKER-IDLE-NO-WAIT-2231",
    )
    .await;

    // Settle Turn 1 into a wait, also persist an earlier unclosed `chariox.wait` row on the same
    // run, and then cancel the active wait through the real owner-cancel path so the agent is idle
    // with ZERO open waits while an older unclosed `chariox.wait` row remains in the run's history.
    rig.settle_turn_into_wait().await;
    rig.runtime.owned.write_kernel_tool_row(
        &rig.session_id,
        &rig.agent_id,
        &rig.initial_run_id,
        "wait:earlier-task:50",
        serde_json::json!({
            "tool": "chariox.wait",
            "id": "wait:earlier-task:50",
            "work_id": "earlier-task",
            "status": "running",
            "background": true,
            "input": {"reason": "earlier wait"},
            "started_at_ms": 50,
            "finished_at_ms": null,
        }),
    );
    let waiting_task = rig
        .runtime
        .owned
        .waiting_tasks(&rig.session_id, &rig.agent_id)
        .into_iter()
        .next()
        .expect("turn 1 wait task exists");
    let wait_started_at_ms = waiting_task
        .wait
        .as_ref()
        .map(|w| w.started_at_ms)
        .expect("wait timestamp exists");
    rig.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CancelOwnerWait {
                task: waiting_task.task_id.clone(),
                room: rig.session_id.clone(),
                owner: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                started_at_ms: wait_started_at_ms,
            },
        )
        .expect("owner wait cancel should succeed");
    rig.runtime.owned.record_wait_cancelled(&waiting_task);
    assert!(
        rig.runtime
            .owned
            .waiting_tasks(&rig.session_id, &rig.agent_id)
            .is_empty(),
        "agent must have zero open waits before account-only switch"
    );

    // Same provider and model, ONLY the account changes (like `lane-move.mjs`).
    let (_, applies) = rig
        .change_profile("dev-stub", "acct-b", "model-same", false)
        .await;
    assert_eq!(
        applies,
        crate::local::SettingsApplies::Now,
        "idle agent with zero open waits must apply account change immediately"
    );
    let old_run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&rig.initial_run_id)
        .expect("old run record exists");
    assert_eq!(
        old_run.state(),
        ProviderRunState::Ended,
        "old run must be Ended after account-only change"
    );

    // Next turn must launch a brand-new run on `acct-b` with the same provider/model.
    let attachment = rig
        .runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(&rig.session_id)
        .into_iter()
        .next()
        .expect("attachment exists");
    let submission = rig
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: rig.session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "prompt-after-idle-account-switch",
                &attachment,
                &rig.agent_id,
                "report your account",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt after idle account switch should submit");
    let dispatch = submission
        .dispatch
        .expect("prompt after idle account switch must dispatch locally");
    assert_ne!(
        dispatch.provider_run_id, rig.initial_run_id,
        "idle agent must not reuse old provider run after account-only change"
    );
    let new_run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&dispatch.provider_run_id)
        .expect("new run exists");
    assert_eq!(new_run.provider(), "dev-stub");
    assert_eq!(new_run.account_profile(), "acct-b");
    assert_eq!(new_run.model(), "model-same");

    rig.cleanup_live_runs().await;
}

/// Row 2882: an old background command whose OS process has already exited does NOT block an
/// idle agent's provider/account switch, while a still-running background command DOES hold
/// the old process and tells the person "when its background command ends (<name>)".
#[tokio::test]
async fn row2882_dead_background_command_does_not_block_switch_and_live_command_is_named() {
    // 1. Dead recorded PID: must not block idle account switch.
    let dead_rig = WaitingAgentRig::start(
        "row2882-dead-bg-switch",
        "dev-stub",
        Some("acct-a"),
        "model-same",
        "MARKER-ROW2882-DEAD",
    )
    .await;
    dead_rig.settle_turn_into_wait().await;
    dead_rig
        .runtime
        .owned
        .operational_history_store
        .append_transcript(
            &crate::history::SessionHistoryEntry::provider_output(
                &dead_rig.session_id,
                &dead_rig.initial_run_id,
                Some(&dead_rig.agent_id),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some("toolu_dead_bg".into()),
                serde_json::json!({
                    "id": "toolu_dead_bg",
                    "tool": "Bash",
                    "status": "completed",
                    "input": { "command": "sleep 1", "description": "Stale exited build" },
                    "pid": 999_999_999u32,
                    "background": true,
                    "started_at_ms": 1,
                    "finished_at_ms": null
                })
                .to_string(),
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .expect("stale background tool row should persist");

    let (updated, applies) = dead_rig
        .change_profile("dev-stub", "acct-b", "model-same", false)
        .await;
    assert_eq!(updated.provider_account_profile(), "acct-b");
    assert_eq!(
        applies,
        crate::local::SettingsApplies::Now,
        "a background command whose OS process is gone must not hold the old run"
    );
    assert_eq!(
        dead_rig
            .runtime
            .owned
            .provider_store
            .get_run(&dead_rig.initial_run_id)
            .expect("old run exists")
            .state(),
        ProviderRunState::Ended,
        "old run must be retired immediately when only a dead background command was recorded"
    );
    dead_rig.cleanup_live_runs().await;

    // 2. Live background command (current process PID is guaranteed alive): holds the old run
    //    and announces "when its background command ends (<name>)".
    let live_rig = WaitingAgentRig::start(
        "row2882-live-bg-switch",
        "dev-stub",
        Some("acct-a"),
        "model-same",
        "MARKER-ROW2882-LIVE",
    )
    .await;
    live_rig.settle_turn_into_wait().await;
    live_rig
        .runtime
        .owned
        .operational_history_store
        .append_transcript(
            &crate::history::SessionHistoryEntry::provider_output(
                &live_rig.session_id,
                &live_rig.initial_run_id,
                Some(&live_rig.agent_id),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some("toolu_live_bg".into()),
                serde_json::json!({
                    "id": "toolu_live_bg",
                    "tool": "Bash",
                    "status": "completed",
                    "input": { "command": "cargo test --workspace" },
                    "pid": std::process::id(),
                    "background": true,
                    "started_at_ms": 1,
                    "finished_at_ms": null
                })
                .to_string(),
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .expect("live background tool row should persist");

    let (updated, applies) = live_rig
        .change_profile("dev-stub", "acct-b", "model-same", false)
        .await;
    assert_eq!(updated.provider_account_profile(), "acct-b");
    assert_eq!(
        applies,
        crate::local::SettingsApplies::AtTurnEnd,
        "a live background command must defer retirement until it ends"
    );
    let notices = live_rig.notices();
    assert!(
        notices.iter().any(|line| {
            line.contains("when its background command ends (cargo test --workspace).")
        }),
        "person must see which background command holds the switch: {notices:?}"
    );
    live_rig.cleanup_live_runs().await;
}

/// Row 2882: when a background command initially held a stale run at profile-change time and
/// then exited without recording `finished_at_ms`, `provider_prompt_launch` must still retire
/// the stale run and start the next turn on the new account.
#[tokio::test]
async fn row2882_next_prompt_launch_retires_stale_run_despite_dead_background_command() {
    let rig = WaitingAgentRig::start(
        "row2882-next-launch-dead-bg",
        "dev-stub",
        Some("acct-a"),
        "model-same",
        "MARKER-ROW2882-NEXT",
    )
    .await;
    rig.settle_turn_into_wait().await;

    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("background sleep child should spawn");
    let child_pid = child.id();

    rig.runtime
        .owned
        .operational_history_store
        .append_transcript(
            &crate::history::SessionHistoryEntry::provider_output(
                &rig.session_id,
                &rig.initial_run_id,
                Some(&rig.agent_id),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some("toolu_exiting_bg".into()),
                serde_json::json!({
                    "id": "toolu_exiting_bg",
                    "tool": "Bash",
                    "status": "completed",
                    "input": { "command": "sleep 60", "description": "Exiting background build" },
                    "pid": child_pid,
                    "background": true,
                    "started_at_ms": 1,
                    "finished_at_ms": null
                })
                .to_string(),
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .expect("background tool row should persist");

    // While the child is live, the account change defers retirement of the old run.
    let (updated, applies) = rig
        .change_profile("dev-stub", "acct-b", "model-same", false)
        .await;
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(updated.provider_account_profile(), "acct-b");
    assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
    assert_ne!(
        rig.runtime
            .owned
            .provider_store
            .get_run(&rig.initial_run_id)
            .expect("old run exists")
            .state(),
        ProviderRunState::Ended,
        "live background command must initially hold the old run"
    );

    // Once the child has exited (even with `finished_at_ms: null` still in history), launching the
    // next turn must retire the stale run and start on the new account.
    let next_run_id = rig
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&rig.session_id, &rig.agent_id)
        })
        .await
        .expect("next prompt launch must succeed");
    assert_ne!(
        next_run_id, rig.initial_run_id,
        "next prompt launch must not reuse a stale run held only by an exited background command"
    );
    assert_eq!(
        rig.runtime
            .owned
            .provider_store
            .get_run(&rig.initial_run_id)
            .expect("old run exists")
            .state(),
        ProviderRunState::Ended,
        "next prompt launch must retire the stale run when only a dead background command remains"
    );
    let next_run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&next_run_id)
        .expect("replacement run exists");
    assert_eq!(next_run.account_profile(), "acct-b");
    rig.cleanup_live_runs().await;
}
