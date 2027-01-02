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
                    for_a_guest: None,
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

    fn run(&self, run_id: &str) -> crate::provider::RuntimeProviderRun {
        self.runtime.owned.provider_store.get_run(run_id).unwrap()
    }

    async fn fail_start(&self, run_id: &str) {
        let run = self.run(run_id);
        assert_eq!(run.state(), ProviderRunState::Starting);
        self.runtime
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
    }

    /// Ends the run and starts another one for `agent_id`, as a finished sign-in does.
    async fn replace(&self, run_id: &str, agent_id: &str) {
        self.end(run_id).await;
        self.relaunch(run_id, agent_id);
    }

    async fn end(&self, run_id: &str) {
        self.runtime
            .retire_owned_provider_run_after_terminal_failure(
                &self.leased.backing_session_id,
                run_id,
            )
            .await;
    }

    fn relaunch(&self, run_id: &str, agent_id: &str) {
        let run = self.run(run_id);
        let request = super::provider_reload::policy_reload_launch_request(
            &run,
            agent_id,
            crate::provider::ProviderResumeState::default(),
        );
        self.runtime
            .spawn_provider_relaunch(request, 3_600_000, Some(run_id.into()), 0);
    }

    async fn queue_is_empty(&self) -> bool {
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
        queued.is_empty()
    }

    async fn workflow_turn_is_open(&self) -> bool {
        self.runtime
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .has_leased_workflow_turn_binding_for_test(HOME_PROMPT)
            })
            .await
    }

    /// Nothing is left that could run the prompt, and the home hears that it ended.
    async fn assert_ended_and_gone(&self, run_id: &str, failure: &str) {
        assert!(
            self.queue_is_empty().await,
            "the ended prompt would run in front of the next one"
        );
        // Gone before the home asks: it may never ask again.
        assert!(
            !self.workflow_turn_is_open().await,
            "the worker still holds the workflow turn open"
        );
        let event = self
            .home_asks(run_id)
            .await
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
            .contains(failure));
        let ended: Vec<_> = completions
            .iter()
            .map(|completion| completion.home_prompt_id.as_deref())
            .collect();
        assert_eq!(ended, [Some(HOME_PROMPT)]);
        // The home may have stored the run as ended before it failed, so the completion says why.
        let reason = &completions[0].failure.as_ref().expect("a failure").reason;
        assert!(reason.contains(failure), "{reason}");
    }

    async fn home_asks(&self, run_id: &str) -> Option<RelayPeerEvent> {
        self.runtime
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
            .map(|(_, event)| event)
    }
}

async fn eventually<T>(what: &str, mut look: impl AsyncFnMut() -> Option<T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(found) = look().await {
                return found;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"))
}

#[tokio::test]
async fn a_leased_prompt_whose_start_failed_does_not_wait_for_the_next_one() {
    for from_workflow in [false, true] {
        let worker = worker();
        let run_id = worker.submit(from_workflow).await;
        worker.fail_start(&run_id).await;
        worker.assert_ended_and_gone(&run_id, FAILURE).await;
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
        worker.assert_ended_and_gone(&run_id, FAILURE).await;
    }
}

#[tokio::test]
async fn a_leased_prompt_goes_when_the_replacement_of_its_start_fails() {
    for from_workflow in [false, true] {
        let worker = worker();
        let run_id = worker.submit(from_workflow).await;
        worker
            .replace(&run_id, &worker.leased.backing_agent_id)
            .await;
        let replacement = eventually("the replacement starts", async || {
            worker
                .runtime
                .owned
                .provider_store
                .get_run_for_agent(
                    &worker.leased.backing_session_id,
                    &worker.leased.backing_agent_id,
                )
                .filter(|run| run.id() != run_id)
        })
        .await;
        assert!(
            !worker.queue_is_empty().await,
            "the prompt waits for the replacement"
        );
        worker.fail_start(replacement.id()).await;
        // The home still names the run it was given.
        worker.assert_ended_and_gone(&run_id, FAILURE).await;
    }
}

#[tokio::test]
async fn a_leased_prompt_goes_when_the_replacement_of_its_start_never_starts() {
    for from_workflow in [false, true] {
        let worker = worker();
        let run_id = worker.submit(from_workflow).await;
        worker.replace(&run_id, "no-such-agent").await;
        eventually("the prompt leaves the queue", async || {
            worker.queue_is_empty().await.then_some(())
        })
        .await;
        worker.assert_ended_and_gone(&run_id, "no-such-agent").await;
    }
}

/// A reload waits before it starts the replacement, and the home asks in that time.
#[tokio::test]
async fn a_home_that_asked_before_the_replacement_failed_still_hears_the_reason() {
    for from_workflow in [false, true] {
        let worker = worker();
        let run_id = worker.submit(from_workflow).await;
        worker.end(&run_id).await;
        if let Some(RelayPeerEvent::LeasedRuntimeProjection { completions, .. }) =
            worker.home_asks(&run_id).await
        {
            assert!(
                completions.is_empty(),
                "the prompt still waits: {completions:?}"
            );
        }
        worker.relaunch(&run_id, "no-such-agent");
        eventually("the prompt leaves the queue", async || {
            worker.queue_is_empty().await.then_some(())
        })
        .await;
        worker.assert_ended_and_gone(&run_id, "no-such-agent").await;
    }
}
