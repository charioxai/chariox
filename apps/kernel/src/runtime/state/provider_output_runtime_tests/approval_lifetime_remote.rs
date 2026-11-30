//! Home-side recorded worker events, with no local provider process or run.
use super::*;
use crate::session::{
    DurablePromptDeliveryPhase, NativeInteractionOrigin, PromptQueueItem, PromptStatus,
};
use crate::transport::relay_peer::RemoteNativeInteractionContext;

async fn home(current_worker: Option<&str>, prompt: bool) -> Fixture {
    let worktree = crate::test_support::TestWorktree::new("approval-remote-home");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "remote-test",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker".into(),
                worker_machine_id: "machine-worker".into(),
                execution_lease_id: "execution-lease".into(),
                leased_agent_id: "leased-agent".into(),
                active_worker_provider_run_id: current_worker.map(str::to_owned),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    if prompt {
        runtime
            .owned
            .prompt_state_owner
            .activate_prompt(
                &session,
                PromptQueueItem::new(
                    "home-A",
                    attachment.id(),
                    agent.id(),
                    "remote A",
                    PromptStatus::Running,
                ),
            )
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .mark_active_prompt_delivery(
                &session,
                agent.id(),
                "home-A",
                DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .unwrap();
    }
    assert!(runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent.id())
        .is_none());
    Fixture {
        runtime,
        session: session.id().into(),
        agent: agent.id().into(),
        attachment: attachment.id().into(),
        run: "worker-run".into(),
        _worktree: worktree,
    }
}
fn context(f: &Fixture, prompt: bool) -> RemoteNativeInteractionContext {
    RemoteNativeInteractionContext {
        home_session_id: f.session.clone(),
        home_agent_id: f.agent.clone(),
        leased_agent_id: "leased-agent".into(),
        worker_provider_run_id: f.run.clone(),
        home_prompt_id: prompt.then(|| "home-A".into()),
    }
}
async fn register(
    f: &Fixture,
    prompt: bool,
) -> tokio::sync::oneshot::Receiver<PendingInteractionResolution> {
    let origin = if prompt {
        NativeInteractionOrigin::Prompt {
            provider_run_id: f.run.clone(),
            prompt_id: "home-A".into(),
        }
    } else {
        NativeInteractionOrigin::ProviderStartup {
            provider_run_id: f.run.clone(),
        }
    };
    f.runtime
        .create_runtime_interaction_with_forwarding(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.session,
            native_approval(f, Some(origin)),
            Some(&context(f, prompt)),
        )
        .await
        .unwrap()
}
fn bind(f: &Fixture, id: Option<&str>) {
    f.runtime
        .owned
        .agent_store
        .set_remote_execution_active_worker_provider_run_id(&f.agent, id.map(str::to_owned))
        .unwrap();
}
fn assert_pending(
    f: &Fixture,
    receiver: &mut tokio::sync::oneshot::Receiver<PendingInteractionResolution>,
) {
    f.runtime.owned.withdraw_stale_agent_interactions();
    assert!(matches!(
        receiver.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(
        f.runtime
            .owned
            .session_snapshot(&f.session)
            .unwrap()
            .active_interactions()
            .len(),
        1
    );
}
#[tokio::test]
async fn approval_lifetime_remote_prompt_before_ack_survives_binding_and_answers() {
    for previous in [None, Some("previous-worker-run")] {
        let f = home(previous, true).await;
        let mut rx = register(&f, true).await;
        assert_pending(&f, &mut rx);
        bind(&f, Some(&f.run));
        let session = f
            .runtime
            .owned
            .session_store
            .get_session(&f.session)
            .unwrap();
        f.runtime
            .owned
            .prompt_state_owner
            .mark_active_prompt_delivery(
                &session,
                &f.agent,
                "home-A",
                DurablePromptDeliveryPhase::Delivered,
                Some(f.run.clone()),
                None,
            )
            .unwrap();
        assert_pending(&f, &mut rx);
        f.runtime
            .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
            .await
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().choice_id.as_deref(), Some("allow"));
    }
}
#[tokio::test]
async fn approval_lifetime_remote_startup_before_binding_is_answerable() {
    let f = home(None, false).await;
    let mut rx = register(&f, false).await;
    assert_pending(&f, &mut rx);
    f.runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().status, "answered");
}
// MP-08 / MP-10 / MP-11: Historical projections cannot deny a new launch approval.
#[tokio::test]
async fn approval_lifetime_remote_startup_before_binding_with_ended_history_is_answerable() {
    for observe_binding in [false, true] {
        let f = home(None, false).await;
        project_worker_run(&f, "previous-worker-run");
        let mut old = f
            .runtime
            .owned
            .provider_store
            .get_latest_run_for_agent(&f.session, &f.agent)
            .unwrap();
        old.mark_ended();
        f.runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(old);
        let mut rx = register(&f, false).await;
        assert_pending(&f, &mut rx);
        if observe_binding {
            bind(&f, Some(&f.run));
            project_worker_run(&f, &f.run);
            assert_pending(&f, &mut rx);
        }
        f.runtime
            .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
            .await
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().status, "answered");
    }
}

#[tokio::test]
async fn approval_lifetime_remote_startup_during_replacement_dispatch_expires_on_cancel() {
    let f = home(Some("previous-worker-run"), true).await;
    let mut rx = register(&f, false).await;
    assert_pending(&f, &mut rx);
    f.runtime
        .owned
        .cancel_active_prompt_only(&f.session, &f.agent)
        .unwrap();
    f.assert_withdrawn(&mut rx).await;
}
#[tokio::test]
async fn approval_lifetime_remote_old_callback_is_refused_during_followup_dispatch() {
    let f = home(None, true).await;
    let old_context = context(&f, true);
    let interaction = native_approval(
        &f,
        Some(NativeInteractionOrigin::Prompt {
            provider_run_id: f.run.clone(),
            prompt_id: "worker-A".into(),
        }),
    );
    f.runtime
        .owned
        .cancel_active_prompt_only(&f.session, &f.agent)
        .unwrap();
    let session = f
        .runtime
        .owned
        .session_store
        .get_session(&f.session)
        .unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .activate_prompt(
            &session,
            PromptQueueItem::new(
                "home-B",
                &f.attachment,
                &f.agent,
                "B",
                PromptStatus::Running,
            ),
        )
        .unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .mark_active_prompt_delivery(
            &session,
            &f.agent,
            "home-B",
            DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )
        .unwrap();
    let resolution = crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
        &f.runtime,
        old_context,
        interaction,
    )
    .await
    .unwrap();
    assert_eq!(resolution.status, "timed_out");
    assert!(resolution.choice_id.is_none() && resolution.reply.is_none());
    assert!(f
        .runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .is_err());
}
#[tokio::test]
async fn approval_lifetime_remote_binding_mismatch_or_lease_replacement_refuses_late_answer() {
    for change_lease in [false, true] {
        let f = home(Some("worker-run"), false).await;
        let mut rx = register(&f, false).await;
        assert_pending(&f, &mut rx);
        if change_lease {
            let mut remote = f
                .runtime
                .owned
                .agent_store
                .get_agent(&f.agent)
                .unwrap()
                .remote_execution()
                .unwrap()
                .clone();
            remote.execution_lease_id = "replacement-lease".into();
            f.runtime
                .owned
                .agent_store
                .bind_remote_execution(&f.agent, remote)
                .unwrap();
        } else {
            bind(&f, Some("replacement-worker-run"));
        }
        assert!(f
            .runtime
            .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
            .await
            .is_err());
        f.assert_withdrawn(&mut rx).await;
    }
}
#[tokio::test]
async fn approval_lifetime_remote_projected_exit_refuses_answer_without_raw_worker_run() {
    let f = home(Some("worker-run"), false).await;
    let mut rx = register(&f, false).await;
    let request = crate::provider::LaunchProviderRequest::new(
        &f.session,
        "dev-stub",
        "claude-code",
        "default",
        "sonnet",
    )
    .with_agent_id(&f.agent);
    let mut run = crate::provider::RuntimeProviderRun::new(
        crate::provider::projected_leased_provider_run_id("leased-agent", &f.run),
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "recorded-exit".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_ended();
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run);
    assert!(f.runtime.owned.provider_store.get_run(&f.run).is_err());
    assert!(f
        .runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .is_err());
    f.assert_withdrawn(&mut rx).await;
}

#[tokio::test]
async fn approval_lifetime_remote_cleared_binding_cannot_reopen_pre_ack_allowance() {
    let f = home(None, false).await;
    let mut rx = register(&f, false).await;
    assert_pending(&f, &mut rx);
    bind(&f, Some(&f.run));
    assert_pending(&f, &mut rx);
    bind(&f, None);
    assert!(f
        .runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .is_err());
    f.assert_withdrawn(&mut rx).await;
}

// MP-08 / MP-10 / MP-11: Environment Adjust belongs to the home even when idle.
#[tokio::test]
async fn mp08_mp10_mp11_idle_worker_review_has_home_target() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "home-room", "home-agent", false, "home-user")
        .unwrap();
    let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("native-tui-idle".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let (run, _) = crate::app::RemoteLeaseRuntime::new(&mut app)
        .submit_leased_prompt(&leased.id, "fixture task", Vec::new())
        .unwrap();
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    runtime
        .owned
        .complete_local_prompt_without_advance(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            Some(&run),
        )
        .unwrap();
    runtime.owned.active_turns.clear(&run);
    let target = runtime
        .leased_interaction_home_target(&leased.backing_session_id, &leased.backing_agent_id, None)
        .await
        .unwrap();
    runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&leased.backing_session_id, &run)
        .unwrap();
    let (_, home, context, _) = target.expect("idle kernel review must reach the home");
    assert_eq!(home, "home-kernel");
    assert_eq!(context.worker_provider_run_id, run);
    assert!(runtime
        .leased_interaction_home_target(&leased.backing_session_id, &leased.backing_agent_id, None)
        .await
        .unwrap()
        .is_none());
}

fn project_worker_run(f: &Fixture, worker_run: &str) {
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };
    let request = LaunchProviderRequest::new(&f.session, "codex", "codex", "default", "fixture")
        .with_agent_id(&f.agent);
    let mut run = RuntimeProviderRun::new(
        crate::provider::projected_leased_provider_run_id("leased-agent", worker_run),
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "projection fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    // Fixtures represent distinct launches even when constructed in one millisecond.
    if let Some(previous) = f
        .runtime
        .owned
        .provider_store
        .get_latest_run_for_agent(&f.session, &f.agent)
    {
        let mut value = serde_json::to_value(&run).unwrap();
        let later = previous.last_activity_at_ms().max(previous.started_at_ms()) + 1;
        value["started_at_ms"] = serde_json::json!(later);
        value["last_activity_at_ms"] = serde_json::json!(later);
        run = serde_json::from_value(value).unwrap();
    }
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run);
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_expires_on_projected_run_replacement() {
    let f = home(None, false).await;
    project_worker_run(&f, &f.run);
    let mut receiver = register(&f, false).await;
    assert_pending(&f, &mut receiver);
    project_worker_run(&f, "replacement");
    f.runtime.owned.withdraw_stale_agent_interactions();
    f.assert_withdrawn(&mut receiver).await;
}

// MP-08 / MP-10 / MP-11: Idle kernel choices require a live projection,
// while provider-native startup permissions retain their pre-ACK allowance.
async fn register_idle_review(
    f: &Fixture,
) -> tokio::sync::oneshot::Receiver<PendingInteractionResolution> {
    let interaction = crate::session::RuntimeInteraction::new(
        f.id(),
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Review setup",
        vec![crate::session::RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        None,
        Some(900),
        None,
    )
    .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
        provider_run_id: f.run.clone(),
    }));
    f.runtime
        .create_runtime_interaction_with_forwarding(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.session,
            interaction,
            Some(&context(f, false)),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_requires_live_projection() {
    let f = home(None, false).await;
    let mut receiver = register_idle_review(&f).await;
    f.assert_withdrawn(&mut receiver).await;
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_survives_dispatch_binding_clear() {
    let f = home(Some("worker-run"), false).await;
    project_worker_run(&f, &f.run);
    let mut receiver = register_idle_review(&f).await;
    assert_pending(&f, &mut receiver);
    bind(&f, None);
    assert_pending(&f, &mut receiver);
    f.runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .unwrap();
    assert_eq!(receiver.await.unwrap().status, "answered");
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_expires_on_projected_exit() {
    let f = home(None, false).await;
    project_worker_run(&f, &f.run);
    let mut receiver = register_idle_review(&f).await;
    assert_pending(&f, &mut receiver);
    let mut run = f
        .runtime
        .owned
        .provider_store
        .get_latest_run_for_agent(&f.session, &f.agent)
        .unwrap();
    run.mark_ended();
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run);
    f.runtime.owned.withdraw_stale_agent_interactions();
    f.assert_withdrawn(&mut receiver).await;
}

#[tokio::test]
async fn mp08_mp10_mp11_active_worker_choice_retains_dispatch_pre_ack_allowance() {
    let f = home(Some("previous-worker"), true).await;
    let interaction = crate::session::RuntimeInteraction::new(
        f.id(),
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Review setup",
        vec![crate::session::RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        None,
        Some(900),
        None,
    )
    .with_native_origin(Some(NativeInteractionOrigin::Prompt {
        provider_run_id: f.run.clone(),
        prompt_id: "home-A".into(),
    }));
    let mut receiver = f
        .runtime
        .create_runtime_interaction_with_forwarding(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.session,
            interaction,
            Some(&context(&f, true)),
        )
        .await
        .unwrap();
    assert_pending(&f, &mut receiver);
    f.runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .unwrap();
    assert_eq!(receiver.await.unwrap().status, "answered");
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_expires_when_projection_replaces_bound_run() {
    let f = home(Some("worker-run"), false).await;
    project_worker_run(&f, &f.run);
    let mut receiver = register_idle_review(&f).await;
    assert_pending(&f, &mut receiver);
    project_worker_run(&f, "replacement");
    f.runtime.owned.withdraw_stale_agent_interactions();
    f.assert_withdrawn(&mut receiver).await;
}

#[tokio::test]
async fn mp08_mp10_mp11_idle_home_review_prefers_live_projection_over_ended_history() {
    let f = home(None, false).await;
    project_worker_run(&f, "old-run");
    let mut old = f
        .runtime
        .owned
        .provider_store
        .get_latest_run_for_agent(&f.session, &f.agent)
        .unwrap();
    old.mark_ended();
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(old.clone());
    project_worker_run(&f, &f.run);
    let current = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.session, &f.agent)
        .unwrap();
    let mut value = serde_json::to_value(&old).unwrap();
    value["last_activity_at_ms"] = serde_json::json!(current.last_activity_at_ms() + 1);
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(serde_json::from_value(value).unwrap());
    let mut receiver = register_idle_review(&f).await;
    assert_pending(&f, &mut receiver);
    f.runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .unwrap();
    assert_eq!(receiver.await.unwrap().status, "answered");
}
#[tokio::test]
async fn approval_lifetime_remote_retried_forward_joins_the_same_decision() {
    // A worker re-forwards an approval after a relay hiccup: the human sees one
    // card, both forwards get its answer, and a forward after the answer gets
    // that answer instead of a second card.
    let f = home(Some("worker-run"), true).await;
    let origin = NativeInteractionOrigin::Prompt {
        provider_run_id: f.run.clone(),
        prompt_id: "home-A".into(),
    };
    let admitted = native_approval(&f, Some(origin));
    let forward = |f: &Fixture| {
        let runtime = f.runtime.clone();
        let context = context(f, true);
        let interaction = admitted.clone();
        tokio::spawn(async move {
            crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
                &runtime,
                context,
                interaction,
            )
            .await
        })
    };
    let first = forward(&f);
    let pending = || {
        f.runtime
            .owned
            .session_snapshot(&f.session)
            .unwrap()
            .active_interactions()
            .len()
    };
    while pending() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let retry = forward(&f);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(pending(), 1);
    f.runtime
        .resolve_runtime_interaction(&f.session, &f.id(), "allow", None)
        .await
        .unwrap();
    for handle in [first, retry] {
        let resolution = tokio::time::timeout(std::time::Duration::from_secs(2), handle)
            .await
            .expect("every forward of the decision gets its answer")
            .unwrap()
            .unwrap();
        assert_eq!(
            (resolution.status.as_str(), resolution.choice_id.as_deref()),
            ("answered", Some("allow"))
        );
    }
    let late = tokio::time::timeout(std::time::Duration::from_secs(2), forward(&f))
        .await
        .expect("a forward after the answer gets the answer")
        .unwrap()
        .unwrap();
    assert_eq!(late.choice_id.as_deref(), Some("allow"));
    assert_eq!(pending(), 0);
}

#[tokio::test]
async fn taxonomy_forwarded_popup_keeps_both_question_shapes_and_browser_type_at_home() {
    use crate::session::{
        RuntimeInteractionBrowserRect, RuntimeInteractionBrowserRegion,
        RuntimeInteractionCustomChoice, RuntimeInteractionView,
    };
    for (fixed, browser) in [(false, false), (true, false), (true, true)] {
        let f = home(Some("worker-run"), true).await;
        let id = format!("interaction-taxonomy-{}", f.session);
        let choices = if fixed {
            vec![RuntimeInteractionChoice::new("done", "Done", "done", None)]
        } else {
            vec![]
        };
        let mut popup = RuntimeInteraction::new(
            &id,
            "leased-agent",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Question".into()),
            "Which route?",
            choices,
            Some(RuntimeInteractionCustomChoice::new(
                "reply",
                "Something else",
                None,
                Some(1),
                None,
            )),
            Some(30),
            None,
        )
        .with_native_origin(Some(NativeInteractionOrigin::Prompt {
            provider_run_id: f.run.clone(),
            prompt_id: "worker-prompt".into(),
        }));
        if browser {
            popup = popup.with_view(RuntimeInteractionView {
                room_browser: None,
                browser_region: RuntimeInteractionBrowserRegion {
                    tab_id: "tab".into(),
                    reference: "region".into(),
                    generation: 1,
                    document_id: "document".into(),
                    origin: "https://example.invalid".into(),
                    rect: RuntimeInteractionBrowserRect {
                        x: 0,
                        y: 0,
                        width: 20,
                        height: 20,
                    },
                    viewport_width: 800,
                    viewport_height: 600,
                    verification: None,
                    verification_result: None,
                    done_text: None,
                },
            });
        }
        let expected_type = if browser {
            "popup_browser_region"
        } else {
            "Question"
        };
        let sent = crate::transport::relay_peer::RelayPeerRequest::ForwardNativeTurnInteraction {
            context: context(&f, true),
            interaction: popup.with_card_type(expected_type),
        };
        let received: crate::transport::relay_peer::RelayPeerRequest =
            serde_json::from_slice(&serde_json::to_vec(&sent).unwrap()).unwrap();
        let crate::transport::relay_peer::RelayPeerRequest::ForwardNativeTurnInteraction {
            context,
            interaction: popup,
        } = received
        else {
            panic!("expected received popup frame")
        };
        assert_eq!(
            popup.card_type(),
            expected_type,
            "the received peer frame retains the exact individual type before home classification"
        );
        if browser {
            // A typed DTO with no bound Room authority is not a successful leased browser producer.
            // Keep its wire/type/shape checks, but never admit it into the person's user-domain browser.
            assert_eq!(popup.choices().len(), usize::from(fixed));
            assert_eq!(popup.custom_choice().unwrap().id(), "reply");
            for label in [
                "popup_browser_region",
                "Question",
                "provider_native_permission",
            ] {
                // The Question here already has its required free-text choice: its ordinary shape guard passes.
                for invalid_binding in [
                    None,
                    Some(crate::session::RuntimeInteractionRoomBrowser {
                        session_id: "wrong-room".into(),
                        environment_id: "wrong-environment".into(),
                    }),
                ] {
                    let mut view = popup.view().unwrap().clone();
                    view.room_browser = invalid_binding.clone();
                    let relabeled = popup.clone().with_card_type(label).with_view(view);
                    crate::runtime::state::InteractionSurface::native(&relabeled)
                        .expect("the registered presentation and Question answer shape are valid");
                    let error = crate::runtime::native_interaction_bridge::forward_relay_native_interaction(&f.runtime, context.clone(), relabeled).await.unwrap_err();
                    if invalid_binding.is_none() {
                        assert!(
                            matches!(
                                error,
                                DaemonError::UserDomainRefused {
                                    reason: crate::error::UserDomainRefusalReason::NotGranted
                                }
                            ),
                            "{label}"
                        );
                    }
                    assert!(f
                        .runtime
                        .owned
                        .session_snapshot(&f.session)
                        .unwrap()
                        .active_interactions()
                        .is_empty());
                }
            }
            continue;
        }
        let runtime = f.runtime.clone();
        let handle = tokio::spawn(async move {
            crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
                &runtime, context, popup,
            )
            .await
        });
        let shown = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(shown) = f
                    .runtime
                    .owned
                    .session_snapshot(&f.session)
                    .unwrap()
                    .active_interactions()
                    .iter()
                    .find(|item| item.id() == id)
                    .cloned()
                {
                    break shown;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("peer entry admits the forwarded popup at home");
        assert_eq!(
            shown.card_type(),
            if browser {
                "popup_browser_region"
            } else {
                "Question"
            }
        );
        assert_eq!(shown.agent_id(), Some(f.agent.as_str()));
        assert_eq!(shown.choices().len(), usize::from(fixed));
        assert_eq!(shown.custom_choice().unwrap().id(), "reply");
        f.runtime
            .resolve_runtime_interaction(&f.session, &id, "reply", Some("Route Ω"))
            .await
            .unwrap();
        let result = handle.await.unwrap().unwrap();
        assert_eq!(result.status, "answered");
        assert_eq!(result.reply.as_deref(), Some("Route Ω"));
        assert!(f
            .runtime
            .owned
            .session_snapshot(&f.session)
            .unwrap()
            .active_interactions()
            .is_empty());
    }
}

#[tokio::test]
async fn taxonomy_forwarded_popup_refuses_a_missing_wire_type_before_classification() {
    let f = home(Some("worker-run"), true).await;
    let popup = RuntimeInteraction::new(
        "interaction-untyped-question",
        "leased-agent",
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Question".into()),
        "Which route?",
        vec![],
        Some(crate::session::RuntimeInteractionCustomChoice::new(
            "reply",
            "Something else",
            None,
            Some(1),
            None,
        )),
        Some(30),
        None,
    )
    .with_native_origin(Some(NativeInteractionOrigin::Prompt {
        provider_run_id: f.run.clone(),
        prompt_id: "worker-prompt".into(),
    }));
    assert!(popup.card_type().is_empty());
    let refusal = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
            &f.runtime,
            context(&f, true),
            popup,
        ),
    )
    .await
    .expect("a missing individual wire type must refuse before waiting for an answer")
    .unwrap_err();
    assert!(refusal.to_string().contains("not registered"));
    assert!(f
        .runtime
        .owned
        .session_snapshot(&f.session)
        .unwrap()
        .active_interactions()
        .is_empty());
}
