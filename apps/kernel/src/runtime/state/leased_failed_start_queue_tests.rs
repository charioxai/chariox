//! A leased prompt waits in the queue for a run that is still starting, and that start fails. The
//! home ends the prompt with the failure, so the worker may not run it later.

use super::*;
use crate::provider::ProviderRunState;
use crate::transport::relay_peer::{RelayPeerEvent, RemoteGitTurnContext};

const HOME_PROMPT: &str = "home-prompt-1";
const FAILURE: &str = "the provider program ended at once";

struct Worker {
    _router: crate::runtime::router::CommandRouter,
    runtime: KernelRuntimeState,
    leased: crate::execution_lease::LeasedAgent,
}

fn worker() -> Worker {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    // The launch's own end stays away: the tests decide when it fails.
    config.provider_runtime_init_delay_ms = 3_600_000;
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
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    );
    let runtime = router.runtime_state();
    Worker {
        _router: router,
        runtime,
        leased,
    }
}

impl Worker {
    /// Sends the home's prompt, from a person or from a workflow; it is queued for the run whose
    /// id comes back.
    async fn submit(&self, from_workflow: bool) -> String {
        let (run_id, outcome) = self
            .runtime
            .submit_relay_leased_prompt(
                &self.leased.id,
                crate::transport::relay_peer::RelayAgentExecutionProfile {
                    provider: self.leased.provider.clone(),
                    account_profile: self.leased.account_profile.clone(),
                    model: self.leased.model.clone(),
                    effort: self.leased.effort.clone(),
                    service_tier: None,
                },
                None,
                "Work on the request",
                "",
                Vec::new(),
                from_workflow.then(|| crate::execution_lease::RemoteWorkflowTurnContext {
                    home_kernel_id: "home-kernel".into(),
                    home_session_id: "home-session".into(),
                    home_agent_id: "home-agent".into(),
                    workflow_run_id: "home-run".into(),
                    workflow_node_run_id: "home-node-run".into(),
                    delivery_token: "home-turn-token".into(),
                }),
                Some(RemoteGitTurnContext {
                    home_session_id: "home-session".into(),
                    home_agent_id: "home-agent".into(),
                    home_prompt_id: HOME_PROMPT.into(),
                    home_turn_id: HOME_PROMPT.into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "Work on the request".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
                crate::transport::relay_peer::LeasedNativeSkills::default(),
            )
            .await
            .expect("the worker takes the prompt");
        assert!(
            matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Queued { .. }
            ),
            "the prompt is queued for the starting run: {outcome:?}"
        );
        run_id
    }

    /// The home hears that its prompt ended, and nothing is left that could run it.
    async fn assert_ended_and_gone(&self, run_id: &str) {
        // Gone before the home asks: it may never ask again.
        let open_workflow_turn = self
            .runtime
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .has_leased_workflow_turn_binding_for_test(HOME_PROMPT)
            })
            .await;
        assert!(
            !open_workflow_turn,
            "the worker still holds the workflow turn open"
        );
        let (_, event) = self
            .runtime
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .drain_leased_runtime_projection_with_recovery(
                        &self.leased.id,
                        run_id,
                        false,
                        true,
                    )
            })
            .await
            .unwrap()
            .expect("the home hears of the failed start");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            completions,
            ..
        } = event;
        assert!(provider_run
            .unwrap()
            .terminal_diagnostic()
            .unwrap()
            .contains(FAILURE));
        let ended: Vec<_> = completions
            .iter()
            .map(|completion| completion.home_prompt_id.as_deref())
            .collect();
        assert_eq!(ended, [Some(HOME_PROMPT)]);
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.leased.backing_session_id)
            .unwrap();
        let (active, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &self.leased.backing_agent_id);
        assert!(active.is_none(), "{active:?}");
        assert!(
            queued.is_empty(),
            "the ended prompt would run in front of the next one: {queued:?}"
        );
    }
}

#[tokio::test]
async fn a_leased_prompt_whose_start_failed_does_not_wait_for_the_next_one() {
    for from_workflow in [false, true] {
        let worker = worker();
        let run_id = worker.submit(from_workflow).await;
        let run = worker
            .runtime
            .owned
            .provider_store
            .get_run(&run_id)
            .unwrap();
        assert_eq!(run.state(), ProviderRunState::Starting);
        worker
            .runtime
            .fail_provider_launch(
                &crate::app::StartedProviderLaunch {
                    run,
                    previous_active_run_id: None,
                    older_launches: Vec::new(),
                    focus_generation: 0,
                    provider_credential_env: Default::default(),
                },
                &DaemonError::LocalTransport {
                    operation: "initialize remote lease provider runtime",
                    message: FAILURE.into(),
                },
            )
            .await;
        worker.assert_ended_and_gone(&run_id).await;
    }
}

#[tokio::test]
async fn a_leased_prompt_whose_start_failed_while_it_was_queued_is_gone_too() {
    for from_workflow in [false, true] {
        let worker = worker();
        let providers = worker.runtime.owned.provider_store.clone();
        let session_id = worker.leased.backing_session_id.clone();
        crate::app::BEFORE_QUEUE_COMMIT.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |run_id| {
                providers
                    .record_terminal_diagnostic(run_id, FAILURE.to_string())
                    .unwrap();
                providers
                    .terminate_run_provider_only(&session_id, run_id)
                    .unwrap();
            }));
        });
        let run_id = worker.submit(from_workflow).await;
        worker.assert_ended_and_gone(&run_id).await;
    }
}
