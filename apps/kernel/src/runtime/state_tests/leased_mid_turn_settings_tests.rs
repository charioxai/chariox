// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A leased agent's settings changed while its turn runs: the worker takes them at its own step
//! boundary, in a new provider process, and the same turn goes on.

use super::*;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, ProviderRunState};
use crate::runtime::router::CommandRouter;

const NEXT_MODEL: &str = "next-model";

/// A worker whose one leased agent is working on a turn: the provider has the request.
struct RunningLeasedTurn {
    runtime: KernelRuntimeState,
    leased: crate::execution_lease::LeasedAgent,
    run_id: String,
    prompt_id: String,
}

async fn running_leased_turn() -> RunningLeasedTurn {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            false,
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .unwrap();
    let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("first-model".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // The worker's provider run is ready, so the turn is admitted at once.
    let prepared = crate::app::RemoteLeaseRuntime::new(&mut app)
        .prepare_leased_prompt_submission(
            &leased.id,
            "Work on the request",
            "",
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            crate::transport::relay_peer::LeasedNativeSkills::default(),
        )
        .unwrap();
    if let crate::app::PreparedLeasedProviderRun::LaunchRequired(request) = prepared.provider_run {
        app.launch_leased_provider(request).unwrap();
    }
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = router.runtime_state();
    let (run_id, _) = runtime
        .submit_relay_leased_prompt(
            &leased.id,
            crate::transport::relay_peer::RelayAgentExecutionProfile {
                provider: leased.provider.clone(),
                account_profile: leased.account_profile.clone(),
                model: leased.model.clone(),
                effort: leased.effort.clone(),
                service_tier: None,
            },
            None,
            "Work on the request",
            "",
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            crate::transport::relay_peer::LeasedNativeSkills::default(),
        )
        .await
        .expect("the worker admits the turn");
    let session = runtime
        .owned
        .session_store
        .get_session(&leased.backing_session_id)
        .unwrap();
    let prompt_id = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &leased.backing_agent_id)
        .expect("the turn is active")
        .id()
        .to_string();
    runtime
        .owned
        .mark_active_prompt_delivery(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run_id.clone()),
            None,
        )
        .expect("delivery is marked");
    runtime
        .owned
        .prompt_activity
        .write()
        .entry(run_id.clone())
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
    RunningLeasedTurn {
        runtime,
        leased,
        run_id,
        prompt_id,
    }
}

impl RunningLeasedTurn {
    fn live_run(&self) -> crate::provider::RuntimeProviderRun {
        self.runtime
            .owned
            .provider_store
            .get_run_for_agent(
                &self.leased.backing_session_id,
                &self.leased.backing_agent_id,
            )
            .expect("the agent has a provider run")
    }

    fn active_prompt_id(&self) -> Option<String> {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.leased.backing_session_id)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.leased.backing_agent_id)
            .map(|prompt| prompt.id().to_string())
    }
}

#[tokio::test]
async fn a_leased_turn_goes_on_in_a_new_process_when_its_model_changes() {
    let turn = running_leased_turn().await;

    let updated = turn
        .runtime
        .update_relay_leased_agent_profile(
            &turn.leased.id,
            "managed-dev-stub".into(),
            "default".into(),
            Some(NEXT_MODEL.into()),
            None,
            None,
        )
        .await
        .expect("a leased agent accepts a profile change while its turn runs");

    assert_eq!(updated.model.as_deref(), Some(NEXT_MODEL));
    let old_run = turn.live_run();
    assert_eq!(old_run.id(), turn.run_id, "the process keeps working");
    assert!(old_run.settings_stale());

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.leased.backing_session_id, &turn.run_id)
        .await
        .expect("the swap succeeds");

    assert!(swapped);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    let new_run = turn.live_run();
    assert_ne!(new_run.id(), turn.run_id);
    assert_eq!(new_run.model(), NEXT_MODEL);
    assert_eq!(
        turn.active_prompt_id().as_deref(),
        Some(turn.prompt_id.as_str())
    );
}

#[tokio::test]
async fn a_leased_turn_takes_a_mode_change_without_ending() {
    let turn = running_leased_turn().await;

    let updated = turn
        .runtime
        .update_relay_leased_agent_config(
            &turn.leased.id,
            AgentExecutionMode::Plan,
            AgentPermissionLevel::Required,
        )
        .await
        .expect("a leased agent accepts a config change while its turn runs");

    assert_eq!(updated.execution_mode, Some(AgentExecutionMode::Plan));
    assert_eq!(
        updated.permission_level,
        Some(AgentPermissionLevel::Required)
    );
    let run = turn.live_run();
    assert_eq!(run.id(), turn.run_id, "the turn is not ended");
    assert_ne!(run.state(), ProviderRunState::Ended);
    assert_eq!(
        turn.active_prompt_id().as_deref(),
        Some(turn.prompt_id.as_str())
    );
}

/// Row 361: a leased agent's turn was delivered before a cold restart, and the process started
/// for its continuation exited before the continuation reached it. The continuation goes to a
/// new process launched from the lease, with the lease's MCP servers, not to an ordinary run.
#[tokio::test]
async fn a_leased_restart_continuation_moves_off_an_ended_run_to_a_leased_process() {
    let turn = running_leased_turn().await;
    let session_id = turn.leased.backing_session_id.clone();
    let agent_id = turn.leased.backing_agent_id.clone();
    let owned = &turn.runtime.owned;
    let operation_id = owned
        .begin_active_prompt_recovery(&session_id, &agent_id, &turn.prompt_id)
        .expect("recovery should begin")
        .durable_recovery_operation_id()
        .expect("recovery should have an operation")
        .to_string();
    owned
        .mark_active_prompt_recovery_phase(
            &session_id,
            &agent_id,
            &turn.prompt_id,
            &operation_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        )
        .expect("the continuation is being sent");
    // The process exited while idle, as when it could not open the old session.
    let ended = owned
        .provider_store
        .terminate_run_provider_only(&session_id, &turn.run_id)
        .expect("the run should end")
        .into_run();
    owned
        .session_store
        .set_active_provider_run(&session_id, None)
        .expect("the session pointer should clear");
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session_id.clone(),
        provider_run_id: turn.run_id.clone(),
        agent_id: agent_id.clone(),
        prompt_id: turn.prompt_id.clone(),
        target_active_prompt_id: None,
        source_attachment_id: format!(
            "{}{operation_id}",
            crate::runtime::state::restart_recovery_runtime::KERNEL_RECOVERY_ATTACHMENT_PREFIX
        ),
        prompt: "continue the interrupted turn\n".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };

    turn.runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("the continuation should move to a new leased process");

    let session = owned.session_store.get_session(&session_id).unwrap();
    let prompt = owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("the turn should stay active");
    let replacement_id = prompt
        .durable_delivery_provider_run_id()
        .expect("the continuation should reach a process")
        .to_string();
    assert_ne!(replacement_id, turn.run_id);
    assert!(
        owned
            .provider_run_projection
            .is_leased_provider_run(&replacement_id),
        "the replacement process runs for the lease"
    );
    let replacement = owned.provider_store.get_run(&replacement_id).unwrap();
    assert_eq!(replacement.mcp_servers(), ended.mcp_servers());
}

impl RunningLeasedTurn {
    /// The home's next step for the leased agent, as its bounded retry sends it: the same id each time.
    async fn submit_next_step(
        &self,
        model: &str,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        self.runtime
            .submit_relay_leased_prompt(
                &self.leased.id,
                crate::transport::relay_peer::RelayAgentExecutionProfile {
                    provider: self.leased.provider.clone(),
                    account_profile: self.leased.account_profile.clone(),
                    model: Some(model.into()),
                    effort: self.leased.effort.clone(),
                    service_tier: None,
                },
                None,
                "Work on the next step",
                "",
                vec![crate::transport::relay_peer::RelayPromptAttachment {
                    url: "attachment://step.txt".into(),
                    mime: "text/plain".into(),
                    filename: Some("step.txt".into()),
                    contents_base64: Some("c3RlcA==".into()),
                }],
                None,
                Some(crate::transport::relay_peer::RemoteGitTurnContext {
                    home_session_id: "home-session".into(),
                    home_agent_id: "home-agent".into(),
                    home_prompt_id: "home-next-step".into(),
                    home_turn_id: "home-next-step".into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    for_a_guest: None,
                    prompt_origin: None,
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "next step".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
                crate::transport::relay_peer::LeasedNativeSkills::default(),
            )
            .await
    }

    fn attachment_root(&self) -> std::path::PathBuf {
        crate::runtime::agent_actor::prompt_attachment_materialization::inline_prompt_attachment_root(
            &self.leased.backing_session_id,
            &self.leased.backing_agent_id,
        )
    }

    fn attachment_files(&self) -> usize {
        std::fs::read_dir(self.attachment_root()).map_or(0, |files| files.count())
    }

    fn end_turn(&self) {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.leased.backing_session_id)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &self.leased.backing_agent_id)
            .expect("the last turn ends");
    }
}

/// Row 2139: the home has the last turn's answer and sends the next step while the worker still
/// finishes that turn. A step that needs another provider run waits for the end; it does not fail.
#[tokio::test]
async fn the_next_step_waits_for_the_last_turn_when_it_needs_another_provider_run() {
    for (case, model) in [
        ("the home chose another model", NEXT_MODEL),
        ("the provider reported another model", "first-model"),
    ] {
        let turn = running_leased_turn().await;
        let _attachments = crate::test_support::TestTempPath::in_shared_directory(
            turn.attachment_root()
                .parent()
                .expect("an attachment root has a session directory")
                .to_path_buf(),
        );
        if model == "first-model" {
            let mut run = turn.live_run();
            run.set_model("reported-model");
            turn.runtime
                .owned
                .provider_store
                .write()
                .insert_run_for_test(run);
        }

        for _ in 0..2 {
            let refused = turn
                .submit_next_step(model)
                .await
                .expect_err("the last turn still runs");
            assert!(
                !refused.to_string().contains("fences this home prompt"),
                "{case}: {refused}"
            );
        }
        assert_eq!(
            turn.active_prompt_id().as_deref(),
            Some(turn.prompt_id.as_str()),
            "{case}: the last turn goes on"
        );
        assert_eq!(
            turn.attachment_files(),
            0,
            "{case}: a refused step leaves no attachment behind"
        );

        turn.end_turn();
        let (run_id, _) = turn
            .submit_next_step(model)
            .await
            .unwrap_or_else(|error| panic!("{case}: the step starts after the turn: {error}"));
        assert_ne!(run_id, turn.run_id, "{case}: in a new provider run");
        assert_eq!(turn.live_run().model(), model, "{case}");
        assert_eq!(turn.attachment_files(), 1, "{case}");
    }
}
