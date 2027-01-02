use super::*;
use crate::account_profile::{
    ProviderAccountMaterializationState, ProviderAccountMaterializationStatus,
    ProviderAccountMaterializationTargetKind,
};
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, REMOTE_PROVIDER_ACCOUNT_MISSING_CODE,
};

async fn recv_peer_request(
    priority_rx: &mut tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
    target_private_key: &str,
) -> (String, RelayPeerRequest) {
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), priority_rx.recv())
        .await
        .expect("peer request should arrive")
        .expect("peer request channel open");
    let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
        request_id,
        encrypted_request,
        ..
    } = envelope
    else {
        panic!("expected DaemonPeerRequest");
    };
    let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
        target_private_key,
        &encrypted_request,
    )
    .expect("worker should decrypt peer request");
    let request = serde_json::from_slice(&decrypted.plaintext).expect("peer request should decode");
    (request_id, request)
}

async fn reply_peer_response(
    relay_state: &std::sync::Arc<
        tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>,
    >,
    request_id: String,
    target_private_key: &str,
    home_public_key: &str,
    response: &RelayPeerResponse,
) {
    let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
        target_private_key,
        home_public_key,
        &serde_json::to_vec(response).expect("peer response should encode"),
    )
    .expect("worker should encrypt peer response");
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        relay_state,
        request_id,
        "worker-1".to_string(),
        encrypted,
    )
    .await;
}

async fn setup_remote_claude_profile_fixture() -> (
    std::sync::Arc<tokio::sync::Mutex<crate::app::DaemonApp>>,
    KernelRuntimeState,
    String,
    String,
    String,
    crate::config::DaemonConfig,
    String,
    std::sync::Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>,
    tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
) {
    let mut config = crate::config::DaemonConfig::for_tests();
    let relay_url = "ws://127.0.0.1:1".to_string();
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("relay-token".to_string());
    let home_public_key = config.relay_public_key.clone();
    let target_config = crate::config::DaemonConfig::for_tests();
    let (app, runtime, session_id, agent_id) = agent_config_runtime_with_config(config).await;
    app.lock()
        .await
        .agents_mut()
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-1".to_string(),
                worker_machine_id: "machine-1".to_string(),
                execution_lease_id: "lease-1".to_string(),
                leased_agent_id: "leased-agent-1".to_string(),
                active_worker_provider_run_id: Some("worker-run-old".to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("agent should bind to remote execution");

    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let claude = runtime
        .owned
        .provider_account_profiles
        .create_managed(owner, "claude", "Work Claude")
        .expect("claude profile should be created");
    runtime
        .owned
        .provider_account_profiles
        .set_default(owner, "claude", &claude.profile_id)
        .expect("claude default should be set");

    let relay_state = app.lock().await.relay_client_state();
    let (outgoing_tx, priority_rx, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay_state = relay_state.write().await;
        relay_state.test_set_connected_sender(outgoing_tx, relay_url);
        relay_state.remember_peer_public_key("worker-1", target_config.relay_public_key.clone());
    }
    (
        app,
        runtime,
        session_id,
        agent_id,
        claude.profile_id,
        target_config,
        home_public_key,
        relay_state,
        priority_rx,
    )
}

async fn assert_reuses_worker_transferred_claude_copy(worker_returned_profile_id: &str) {
    let (
        _app,
        runtime,
        session_id,
        agent_id,
        home_profile_id,
        target_config,
        home_public_key,
        relay_state,
        mut priority_rx,
    ) = setup_remote_claude_profile_fixture().await;
    let expected_worker_id = if worker_returned_profile_id == "$HOME_PROFILE_ID" {
        home_profile_id.clone()
    } else {
        worker_returned_profile_id.to_string()
    };

    let task = tokio::spawn({
        let runtime = runtime.clone();
        let session_id = session_id.clone();
        let agent_id = agent_id.clone();
        let home_profile_id = home_profile_id.clone();
        async move {
            runtime
                .update_agent_profile(
                    &session_id,
                    &agent_id,
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    Some("claude".to_string()),
                    Some(home_profile_id),
                    Some("claude-sonnet-4-6".to_string()),
                    None,
                )
                .await
        }
    });

    // 1. Lease probe
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    assert!(matches!(
        req,
        RelayPeerRequest::GetLeasedPromptReceipt { .. }
    ));
    reply_peer_response(
        &relay_state,
        req_id,
        &target_config.relay_private_key,
        &home_public_key,
        &RelayPeerResponse::LeasedPromptReceiptQueried { receipt: None },
    )
    .await;

    // 2. EnsureRemoteProviderAccount probe with zero files (no native credentials on wire).
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    let RelayPeerRequest::EnsureRemoteProviderAccount {
        materialization,
        context,
    } = req
    else {
        panic!("expected EnsureRemoteProviderAccount before copying, got {req:?}");
    };
    assert_eq!(context.execution_lease_id, "lease-1");
    assert_eq!(materialization.profile.provider, "claude");
    assert_eq!(materialization.profile.profile_id, home_profile_id);
    assert!(
        materialization.files.is_empty(),
        "Claude probe must never carry native credential files on wire"
    );
    reply_peer_response(
        &relay_state,
        req_id,
        &target_config.relay_private_key,
        &home_public_key,
        &RelayPeerResponse::RemoteProviderAccountEnsured {
            provider: "claude".into(),
            account_profile: expected_worker_id.clone(),
        },
    )
    .await;

    // 3. UpdateLeasedAgentProfile must directly reuse the worker's transferred copy id.
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    let RelayPeerRequest::UpdateLeasedAgentProfile {
        leased_agent_id,
        provider,
        account_profile,
        model,
        ..
    } = req
    else {
        panic!("expected UpdateLeasedAgentProfile reusing worker copy, got {req:?}");
    };
    assert_eq!(leased_agent_id, "leased-agent-1");
    assert_eq!(provider, "claude");
    assert_eq!(account_profile, expected_worker_id);
    assert_eq!(model.as_deref(), Some("claude-sonnet-4-6"));
    reply_peer_response(
        &relay_state,
        req_id,
        &target_config.relay_private_key,
        &home_public_key,
        &RelayPeerResponse::LeasedAgentProfileUpdated {
            leased_agent: crate::execution_lease::LeasedAgent {
                id: "leased-agent-1".to_string(),
                lease_id: "lease-1".to_string(),
                home_agent_id: agent_id.clone(),
                provider: "claude".to_string(),
                account_profile: expected_worker_id.clone(),
                model: Some("claude-sonnet-4-6".to_string()),
                effort: None,
                service_tier: None,
                execution_mode: None,
                permission_level: None,
                backing_session_id: "worker-session-1".to_string(),
                backing_agent_id: "worker-agent-1".to_string(),
                backing_attachment_id: "worker-attachment-1".to_string(),
                created_worktree_id: None,
                projected_prompt_ids: Vec::new(),
                projected_completion_keys: Vec::new(),
                projected_output_history_keys: Vec::new(),
                projected_provider_run: None,
                active_home_prompt_id: None,
                active_home_prompt_started_at_ms: None,
                active_home_prompt_promoted_at_ms: None,
                applied_home_steer_ids: Vec::new(),
                home_steer_receipts: Vec::new(),
                replayable_completion: None,
                skill_names: None,
                skill_view_revision: 0,
                created_at_ms: 1,
            },
        },
    )
    .await;

    let updated = task
        .await
        .expect("profile update task should join")
        .expect("Claude profile update should reuse existing worker copy");
    assert_eq!(updated.provider(), "claude");
    assert_eq!(updated.provider_account_profile(), home_profile_id);
    // Home records Copy = Materialized after worker confirms its transferred copy so the next
    // launch/prompt reuses it immediately without triggering a conflicting second copy.
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", &home_profile_id)
        .expect("claude profile should exist");
    assert!(
        profile.is_installed_at(ProviderAccountMaterializationTargetKind::Copy, "worker-1"),
        "confirmed worker copy should be recorded on home so subsequent prompts do not re-copy: {:?}",
        profile.materializations
    );
}

#[tokio::test]
async fn ensure_agent_account_on_worker_reuses_explicit_worker_copy_without_duplicate_copy() {
    let (
        app,
        runtime,
        _session_id,
        agent_id,
        home_profile_id,
        target_config,
        home_public_key,
        relay_state,
        mut priority_rx,
    ) = setup_remote_claude_profile_fixture().await;
    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "claude",
            Some("claude-sonnet-4-6".to_string()),
            None,
            Some(home_profile_id.clone()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("local agent profile should switch to claude");

    let task = tokio::spawn({
        let runtime = runtime.clone();
        let agent_id = agent_id.clone();
        async move { runtime.ensure_agent_account_on_worker(&agent_id).await }
    });

    // Prompt/launch path probes the worker with empty files before starting any copy, so an
    // explicit CopyProviderAccountToKernel copy already on the worker is reused instead of
    // hitting provider_account_copy_conflict.
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    let RelayPeerRequest::EnsureRemoteProviderAccount {
        context,
        materialization,
    } = req
    else {
        panic!("expected EnsureRemoteProviderAccount probe, got {req:?}");
    };
    assert_eq!(context.execution_lease_id, "lease-1");
    assert_eq!(materialization.profile.provider, "claude");
    assert_eq!(materialization.profile.profile_id, home_profile_id);
    assert!(
        materialization.files.is_empty(),
        "Rule 8 / Row 274: launch/prompt probe must not transmit Claude credentials"
    );
    reply_peer_response(
        &relay_state,
        req_id,
        &target_config.relay_private_key,
        &home_public_key,
        &RelayPeerResponse::RemoteProviderAccountEnsured {
            provider: "claude".to_string(),
            account_profile: "copy-explicit-worker-copy".to_string(),
        },
    )
    .await;

    task.await
        .expect("ensure_agent_account_on_worker task should join")
        .expect("ensure_agent_account_on_worker must reuse existing worker copy without conflict");

    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", &home_profile_id)
        .expect("claude profile should exist");
    assert!(
        profile.is_installed_at(ProviderAccountMaterializationTargetKind::Copy, "worker-1"),
        "reused worker copy must be recorded on home"
    );
    // Second call hits the home Copy fast path with zero peer RPCs.
    runtime
        .ensure_agent_account_on_worker(&agent_id)
        .await
        .expect("second ensure_agent_account_on_worker should succeed from recorded Copy status");
    assert!(
        priority_rx.try_recv().is_err(),
        "second call must not issue another peer RPC once Copy is recorded"
    );
}

#[tokio::test]
async fn ensure_agent_account_on_worker_defers_stale_lease_errors_for_binding_refresh() {
    for (code, message, should_defer) in [
        (
            "unauthorized",
            "authenticated home kernel does not own the leased resource",
            true,
        ),
        (
            "execution_lease_not_found",
            "execution lease `lease-1` was not found",
            true,
        ),
        ("unauthorized", "relay authentication token rejected", false),
    ] {
        let (
            app,
            runtime,
            _session_id,
            agent_id,
            home_profile_id,
            target_config,
            _home_public_key,
            relay_state,
            mut priority_rx,
        ) = setup_remote_claude_profile_fixture().await;
        app.lock()
            .await
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &agent_id,
                "claude",
                Some("claude-sonnet-4-6".to_string()),
                None,
                Some(home_profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("local agent profile should switch to claude");

        let task = tokio::spawn({
            let runtime = runtime.clone();
            let agent_id = agent_id.clone();
            async move { runtime.ensure_agent_account_on_worker(&agent_id).await }
        });

        let (req_id, req) =
            recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
        assert!(
            matches!(req, RelayPeerRequest::EnsureRemoteProviderAccount { .. }),
            "expected EnsureRemoteProviderAccount probe, got {req:?}"
        );
        crate::transport::relay_client::resolve_pending_peer_error_for_test(
            &relay_state,
            req_id,
            "worker-1".to_string(),
            chariox_relay::protocol::RelayError {
                code: code.to_string(),
                message: message.to_string(),
                retryable: false,
            },
        )
        .await;

        let outcome = task
            .await
            .expect("ensure_agent_account_on_worker task should join");
        if should_defer {
            assert!(
                outcome.is_ok(),
                "stale lease error ({code}: {message}) must defer so caller refreshes binding: {outcome:?}"
            );
            let owner = crate::session::DEFAULT_LOCAL_USER_ID;
            let profile = runtime
                .owned
                .provider_account_profiles
                .get(owner, "claude", &home_profile_id)
                .expect("claude profile should exist");
            assert!(
                !profile
                    .is_installed_at(ProviderAccountMaterializationTargetKind::Copy, "worker-1"),
                "deferred stale-lease probe must not fabricate Copy = Materialized status"
            );
        } else {
            assert!(
                outcome.is_err(),
                "unrelated authorization failure ({code}: {message}) must fail closed"
            );
        }
    }
}

#[tokio::test]
async fn claude_profile_update_reuses_explicit_worker_copy_without_home_copy_status() {
    assert_reuses_worker_transferred_claude_copy("copy-explicit-worker-copy").await;
}

#[tokio::test]
async fn claude_profile_update_reuses_managed_context_transferred_profile_without_duplicate() {
    assert_reuses_worker_transferred_claude_copy("$HOME_PROFILE_ID").await;
}

#[tokio::test]
async fn claude_profile_update_clears_stale_home_copy_status_when_worker_lost_copy() {
    let (
        _app,
        runtime,
        session_id,
        agent_id,
        home_profile_id,
        target_config,
        home_public_key,
        relay_state,
        mut priority_rx,
    ) = setup_remote_claude_profile_fixture().await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    // Seed a stale home `Copy` Materialized status while the worker actually lost its copy.
    runtime
        .owned
        .provider_account_profiles
        .update_materialization_status(
            owner,
            "claude",
            &home_profile_id,
            ProviderAccountMaterializationStatus {
                target_kind: ProviderAccountMaterializationTargetKind::Copy,
                target_ref: "worker-1".to_string(),
                state: ProviderAccountMaterializationState::Materialized,
                observed_at_ms: 100,
                last_error: None,
            },
        )
        .expect("stale copy status should seed");

    let task = tokio::spawn({
        let runtime = runtime.clone();
        let session_id = session_id.clone();
        let agent_id = agent_id.clone();
        let home_profile_id = home_profile_id.clone();
        async move {
            runtime
                .update_agent_profile(
                    &session_id,
                    &agent_id,
                    owner,
                    Some("claude".to_string()),
                    Some(home_profile_id),
                    Some("claude-sonnet-4-6".to_string()),
                    None,
                )
                .await
        }
    });

    // 1. Lease probe
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    assert!(matches!(
        req,
        RelayPeerRequest::GetLeasedPromptReceipt { .. }
    ));
    reply_peer_response(
        &relay_state,
        req_id,
        &target_config.relay_private_key,
        &home_public_key,
        &RelayPeerResponse::LeasedPromptReceiptQueried { receipt: None },
    )
    .await;

    // 2. EnsureRemoteProviderAccount must probe the worker even with stale home Copy status,
    // and when the worker reports `provider_account_missing`, home must clear the stale Copy
    // status to Error(WORKER_LOST_COPY) instead of blindly sending UpdateLeasedAgentProfile.
    let (req_id, req) = recv_peer_request(&mut priority_rx, &target_config.relay_private_key).await;
    assert!(
        matches!(req, RelayPeerRequest::EnsureRemoteProviderAccount { .. }),
        "expected EnsureRemoteProviderAccount probe before UpdateLeasedAgentProfile, got {req:?}"
    );
    crate::transport::relay_client::resolve_pending_peer_error_for_test(
        &relay_state,
        req_id,
        "worker-1".to_string(),
        chariox_relay::protocol::RelayError {
            code: REMOTE_PROVIDER_ACCOUNT_MISSING_CODE.to_string(),
            message: "worker lost its Claude copy".to_string(),
            retryable: false,
        },
    )
    .await;

    // The recovery path now attempts Vault unlock / sign-in (which cannot complete in this
    // headless unit test), so wait briefly for the stale Copy status to be marked lost, then
    // cancel the task cleanly.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let profile = runtime
            .owned
            .provider_account_profiles
            .get(owner, "claude", &home_profile_id)
            .expect("claude profile should exist");
        if !profile.is_installed_at(ProviderAccountMaterializationTargetKind::Copy, "worker-1") {
            let lost = profile.materializations.iter().find(|status| {
                status.target_kind == ProviderAccountMaterializationTargetKind::Copy
                    && status.target_ref == "worker-1"
            });
            assert_eq!(
                lost.map(|status| status.state),
                Some(ProviderAccountMaterializationState::Error),
                "stale Copy status must be cleared to Error when worker reports missing: {lost:?}"
            );
            assert_eq!(
                lost.and_then(|status| status.last_error.as_deref()),
                Some("the worker no longer holds the account copy"),
                "lost copy marker must be recorded so recovery allocates a fresh copy operation: {lost:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for stale home Copy status to be cleared"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn prompt_to_forgotten_worker_refuses_before_account_copy_or_prompt_send() {
    crate::test_support::isolated_env_test!();
    let (
        app,
        runtime,
        session_id,
        agent_id,
        home_profile_id,
        target_config,
        _home_public_key,
        _relay_state,
        mut priority_rx,
    ) = setup_remote_claude_profile_fixture().await;
    {
        crate::test_support::authenticate_provider_account(
            &runtime.owned.provider_account_profiles,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &home_profile_id,
        )
        .expect("claude profile should authenticate");
        let mut guard = app.lock().await;
        guard
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &agent_id,
                "claude",
                Some("claude-sonnet-4-6".to_string()),
                None,
                Some(home_profile_id),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("local agent profile should switch to claude");
        guard
            .agents_mut()
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-1".to_string(),
                    worker_machine_id: "machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should rebind with cold worker run");
        let attachment = crate::app::KernelSessionService::new(&mut guard)
            .attach(crate::attachment::AttachRequest::new(
                &session_id,
                "forgotten-worker-account-copy-test",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should join session");
        let attachment_id = attachment.id().to_string();
        drop(guard);

        crate::config::DaemonConfig::approve_remote_machine("machine-1")
            .expect("worker machine should approve");
        crate::config::DaemonConfig::forget_remote_machine("machine-1", |_| {})
            .expect("worker machine should forget");

        let submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    "pending:forgotten-worker-prompt",
                    &attachment_id,
                    &agent_id,
                    "hello on forgotten worker",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .expect("prepared prompt should enter dispatch")
            .expect("prepared prompt should yield a remote dispatch");
        let mut dispatch = submission
            .remote_dispatch
            .expect("remote agent should produce a remote dispatch");

        let outcome = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            crate::runtime::state::remote_prompt_worker_submission_runtime::submit_remote_prompt_to_worker_with_binding_refresh(
                &runtime,
                &mut dispatch,
                "hello on forgotten worker".to_string(),
                Vec::new(),
            ),
        )
        .await;

        if let Ok(chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
            encrypted_request,
            ..
        }) = priority_rx.try_recv()
        {
            let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                &target_config.relay_private_key,
                &encrypted_request,
            )
            .expect("worker should decrypt leaked request");
            let leaked: RelayPeerRequest =
                serde_json::from_slice(&decrypted.plaintext).expect("leaked request should decode");
            panic!("forgotten worker must receive zero peer requests, got {leaked:?}");
        }

        let refusal = outcome
            .expect("submission to forgotten worker must fail immediately without waiting on relay")
            .expect_err("submission to forgotten worker must be refused");
        assert!(
            matches!(
                &refusal,
                DaemonError::RelayTransport {
                    operation: "authorize leased worker",
                    code,
                    retryable: false,
                    ..
                } if code == "unauthorized"
            ),
            "expected authorize leased worker refusal, got {refusal:?}"
        );
        assert!(
            refusal.to_string().contains("was forgotten by the owner"),
            "refusal should name the forgotten machine: {refusal}"
        );
    }
}

#[tokio::test]
async fn account_handoff_and_profile_update_refuse_forgotten_worker_with_zero_peer_requests() {
    crate::test_support::isolated_env_test!();
    let (
        app,
        runtime,
        session_id,
        agent_id,
        home_profile_id,
        _target_config,
        _home_public_key,
        _relay_state,
        mut priority_rx,
    ) = setup_remote_claude_profile_fixture().await;
    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "claude",
            Some("claude-sonnet-4-6".to_string()),
            None,
            Some(home_profile_id.clone()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("local agent profile should switch to claude");

    crate::config::DaemonConfig::approve_remote_machine("machine-1")
        .expect("worker machine should approve");
    crate::config::DaemonConfig::forget_remote_machine("machine-1", |_| {})
        .expect("worker machine should forget");

    let ensure_err = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        runtime.ensure_agent_account_on_worker(&agent_id),
    )
    .await
    .expect("ensure_agent_account_on_worker must fail immediately on forgotten worker")
    .expect_err("ensure_agent_account_on_worker must refuse forgotten worker");
    assert!(
        ensure_err
            .to_string()
            .contains("was forgotten by the owner"),
        "unexpected ensure_agent_account_on_worker error: {ensure_err}"
    );
    assert!(
        priority_rx.try_recv().is_err(),
        "ensure_agent_account_on_worker must send zero peer requests to forgotten worker"
    );

    let reinstall_err = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        runtime.reinstall_remote_native_account(&agent_id),
    )
    .await
    .expect("reinstall_remote_native_account must fail immediately on forgotten worker")
    .expect_err("reinstall_remote_native_account must refuse forgotten worker");
    assert!(
        reinstall_err
            .to_string()
            .contains("was forgotten by the owner"),
        "unexpected reinstall_remote_native_account error: {reinstall_err}"
    );
    assert!(
        priority_rx.try_recv().is_err(),
        "reinstall_remote_native_account must send zero peer requests to forgotten worker"
    );

    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile_err = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        runtime.update_agent_profile(
            &session_id,
            &agent_id,
            owner,
            Some("claude".to_string()),
            Some(home_profile_id),
            Some("claude-sonnet-4-6".to_string()),
            None,
        ),
    )
    .await
    .expect("update_agent_profile must fail immediately on forgotten worker")
    .expect_err("update_agent_profile must refuse forgotten worker");
    assert!(
        profile_err
            .to_string()
            .contains("was forgotten by the owner"),
        "unexpected update_agent_profile error: {profile_err}"
    );
    assert!(
        priority_rx.try_recv().is_err(),
        "update_agent_profile must send zero peer requests to forgotten worker"
    );
}
