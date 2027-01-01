// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! No-session public-protocol drill with a real fixed App ABI worker.
//! Validation enters at the durable broker boundary; the normal pump and
//! RuntimeInteraction/passkey verifier handle the decision.
use super::*;
use crate::{
    durable_state::app_validations::{
        self, EffectReceipt, ValidationCommand, ValidationOperation, ValidationState,
    },
    local::*,
};
use chariox_app_package::{verify, VerificationPolicy};
use chariox_app_runtime::{
    release_store::{ReleaseStore, StageBudget},
    worker_peer::{Broker, BrokerFuture, BrokerRequest, PeerLimits},
    worker_process::test_fixture::{Fixture, Mode},
};

struct RejectBroker;
impl Broker for RejectBroker {
    fn handle(&self, _: BrokerRequest) -> BrokerFuture {
        Box::pin(async {
            Err(chariox_app_runtime::wire::RemoteError {
                code: "FIXTURE_UNSUPPORTED".into(),
                message: "Fixed fixture".into(),
                retryable: None,
            })
        })
    }
}
struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request<'a>(
    router: &'a CommandRouter,
    user: &'a str,
    request: LocalDaemonRequest,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + 'a>,
> {
    // MD-APP: allocate each dispatch at construction, before composing the drill.
    Box::pin(async move {
        let mut command = remote_command_for_request(&request, Some(user));
        command.command_id = format!("user-view-{:016x}", rand::random::<u64>());
        command.caller.connection_class = Some(KernelConnectionClass::Terminal);
        let dispatch = router.dispatch(command, request);
        assert!(
            std::mem::size_of_val(&dispatch) < 64 * 1024,
            "MD-APP/MD-4: App-view admission must fit an ordinary caller stack"
        );
        Box::pin(dispatch).await
    })
}
fn snapshot() -> LocalDaemonRequest {
    LocalDaemonRequest::SubscribeUserAppViews(SubscribeUserAppViewsRequest {
        after: None,
        wait_ms: 0,
    })
}
fn answer(id: &str, passkey: Option<&str>) -> LocalDaemonRequest {
    LocalDaemonRequest::AnswerUserDomainInteraction(AnswerUserDomainInteractionRequest {
        interaction_id: id.into(),
        choice_id: "approve".into(),
        passkey: passkey.map(ApprovalPasskey::new),
        passkey_remember_minutes: None,
    })
}

#[test]
fn user_app_view_no_session_integration_drill() {
    run_drill(false);
}

#[test]
fn user_app_view_close_cancels_a_stalled_channel_call() {
    run_drill(true);
}

fn run_drill(stall: bool) {
    std::thread::Builder::new()
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _entered = runtime.enter();
            let scratch = Scratch(
                std::env::temp_dir()
                    .join(format!("chariox-user-app-{:016x}", rand::random::<u64>())),
            );
            std::fs::create_dir(&scratch.0).unwrap();
            let root = scratch.0.canonicalize().unwrap();
            let test_vault = root.join("fixture-vault.json");
            crate::secret::create_chariox_encrypted_vault_for_test(
                &test_vault,
                "fixture-passphrase",
            )
            .unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(root.join("history"));
            config.user_config_path = root.join("config.toml");
            config.local_socket_path = root.join("kernel.sock");
            config.user_config.state.path = Some(root.join("state.db").display().to_string());
            config.user_config.history.operational.path =
                Some(root.join("events.db").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(root.join("artifacts").display().to_string());
            config.user_config.artifacts.operational.index_path =
                Some(root.join("artifacts.db").display().to_string());
            config.user_config.credential_vault.backend =
                crate::config::CredentialVaultBackend::CharioxEncrypted;
            config.user_config.credential_vault.path = test_vault.display().to_string();
            let app = DaemonApp::bootstrap(config).unwrap();
            let sessions = app.session_state_store();
            assert!(sessions.list_sessions().is_empty());
            let store = app.durable_state_store();
            let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
            let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
            let fixture = Fixture::compile().unwrap();
            let package = verify(
                &bytes,
                &VerificationPolicy::new(LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
            )
            .unwrap();
            ReleaseStore::open_or_create(store.path())
                .unwrap()
                .stage(
                    &package,
                    &bytes,
                    StageBudget {
                        max_stage_bytes: 1024 * 1024,
                        reserved_bytes: 1024 * 1024,
                        host_reserve_bytes: 1024 * 1024,
                    },
                )
                .unwrap();
            let (process, observed) = fixture
                .spawn_blocking(
                    if stall {
                        Mode::ToolStall
                    } else {
                        Mode::ToolEcho
                    },
                    &package,
                )
                .unwrap();
            let (starting, _events) = crate::runtime::app_worker::AppWorkerOwner::start_blocking(
                process,
                &package,
                catalog.clone(),
                Arc::new(RejectBroker),
                PeerLimits::default(),
                runtime.handle().clone(),
            )
            .unwrap();
            let mut registered = starting
                .await_registered_blocking(std::time::Duration::from_secs(3))
                .unwrap();
            let proof = store
                .confirm_app_activation(
                    "alice",
                    registered.catalog().clone(),
                    registered.take_activation_budget().unwrap(),
                )
                .unwrap();
            let (worker, handle) = registered.activate_blocking(proof).unwrap();
            router
                .runtime_state
                .app_control()
                .publish_app_worker("alice", handle)
                .unwrap();
            let outcome = runtime.block_on(Box::pin(async {
                use futures_util::FutureExt;
                std::panic::AssertUnwindSafe(Box::pin(async {
                    let open = LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
                        installation_id: "installed".into(),
                        host: None,
                    });
                    let mut unverified = remote_command_for_request(&open, None);
                    unverified.caller.connection_class =
                        Some(KernelConnectionClass::Unauthenticated);
                    assert!(matches!(
                        router.dispatch(unverified, open.clone()).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    let mut provider = remote_command_for_request(&open, Some("alice"));
                    provider.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
                    assert!(matches!(
                        router.dispatch(provider, open.clone()).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    let opened = request(&router, "alice", open).await;
                    let LocalDaemonResponse::UserAppViewOpened { view, frontend } = opened.unwrap()
                    else {
                        panic!("open native view");
                    };
                    let capture =
                        LocalDaemonRequest::CaptureVisibleRegion(CaptureVisibleRegionRequest {
                            capture_id: "human-capture".into(),
                            surface: ScreenshotSurface::UserAppView {
                                view_id: view.view_id.clone(),
                                generation: 1,
                            },
                            region: ScreenshotRegion {
                                x: 0,
                                y: 0,
                                width: 10,
                                height: 10,
                                viewport_width: 1280,
                                viewport_height: 800,
                                frame_width: 1280,
                                frame_height: 800,
                            },
                        });
                    assert!(
                        request(&router, "bob", capture.clone()).await.is_err(),
                        "another owner cannot capture a view"
                    );
                    assert!(
                        request(&router, "alice", capture.clone()).await.is_err(),
                        "native views have no kernel pixel surface"
                    );
                    let mut provider = remote_command_for_request(&capture, Some("alice"));
                    provider.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
                    assert!(
                        router.dispatch(provider, capture).await.is_err(),
                        "App/agent routes cannot invoke human capture"
                    );
                    assert_eq!(frontend.entry, "index.html");
                    assert!(frontend
                        .assets
                        .iter()
                        .all(|a| !a.path.starts_with("runtime/") && !a.path.contains("..")));
                    assert!(frontend
                        .content_security_policy
                        .contains("connect-src 'none'"));
                    assert!(!frontend.iframe_sandbox.contains("allow-top-navigation"));
                    assert!(
                        sessions.list_sessions().is_empty(),
                        "opening must not create a session"
                    );
                    let fetch = LocalDaemonRequest::GetUserAppViewFrontend(UserAppViewRequest {
                        view_id: view.view_id.clone(),
                    });
                    assert!(matches!(
                        request(&router, "bob", fetch.clone()).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    assert!(matches!(
                        request(&router, "alice", fetch).await.unwrap(),
                        LocalDaemonResponse::UserAppViewFrontend { .. }
                    ));
                    let call = LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                        view_id: view.view_id.clone(),
                        method: "echo".into(),
                        input: serde_json::json!({"text":"native"}),
                        operation_id: None,
                        scope_id: None,
                        prepare_save: None,
                        expected_state_revision: None,
                        draft_ref: None,
                    });
                    assert!(matches!(
                        request(&router, "bob", call.clone()).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    if stall {
                        let call_router = router.clone();
                        let pending_request = call.clone();
                        let mut pending = tokio::spawn(async move {
                            request(&call_router, "alice", pending_request).await
                        });
                        tokio::time::timeout(std::time::Duration::from_secs(3), async {
                            while observed.tool_invocations() == 0 {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                        })
                        .await
                        .unwrap();
                        assert!(!pending.is_finished());
                        request(
                            &router,
                            "alice",
                            LocalDaemonRequest::CloseUserAppView(UserAppViewRequest {
                                view_id: view.view_id.clone(),
                            }),
                        )
                        .await
                        .unwrap();
                        let result =
                            tokio::time::timeout(std::time::Duration::from_secs(3), &mut pending)
                                .await
                                .unwrap()
                                .unwrap()
                                .unwrap();
                        assert!(matches!(
                            result,
                            LocalDaemonResponse::UserAppViewCallResult {
                                error: Some(ref error),
                                ..
                            } if error.code == "CANCELLED"
                        ));
                        tokio::time::timeout(std::time::Duration::from_secs(3), async {
                            while observed.tool_cancellations() == 0 {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                        })
                        .await
                        .unwrap();
                        assert!(sessions.list_sessions().is_empty());
                        return;
                    }
                    let LocalDaemonResponse::UserAppViewCallResult {
                        result: Some(result),
                        error: None,
                    } = request(&router, "alice", call.clone()).await.unwrap()
                    else {
                        panic!("channel call");
                    };
                    assert_eq!(result, serde_json::json!({"ok":true}));
                    let recorded = observed.tool_requests().unwrap();
                    assert_eq!(recorded.len(), 1);
                    assert_eq!(
                        recorded[0]["context"]["actor"],
                        serde_json::json!({"kind":"human","id":"alice"})
                    );
                    assert!(recorded[0]["context"].get("room_id").is_none());
                    assert!(recorded[0]["context"].get("agent_id").is_none());
                    let LocalDaemonResponse::UserAppViewsChanged {
                        cursor,
                        views,
                        interactions,
                        ..
                    } = request(&router, "alice", snapshot()).await.unwrap()
                    else {
                        panic!("subscription");
                    };
                    assert_eq!(views.len(), 1);
                    assert!(interactions.is_empty());
                    // Kernel broker's validated request at its durable boundary.
                    let now = crate::session::unix_epoch_ms();
                    let (parameters, digest) =
                        app_validations::canonical(&serde_json::json!({"text":"native"}));
                    store
                        .app_validation(ValidationCommand::Create(ValidationOperation {
                            operation_id: "view-approval".into(),
                            owner: "alice".into(),
                            installation: "installed".into(),
                            generation: 1,
                            action: "fixture_action".into(),
                            parameters,
                            digest: digest.clone(),
                            state: ValidationState::Pending,
                            expires_ms: now + app_validations::PENDING_MS,
                            callers: serde_json::json!([{"kind":"human","id":"alice"}]).to_string(),
                        }))
                        .unwrap();
                    router.runtime_state.schedule_app_validation_pump();
                    let snapshot = tokio::time::timeout(
                        std::time::Duration::from_secs(3),
                        request(
                            &router,
                            "alice",
                            LocalDaemonRequest::SubscribeUserAppViews(
                                SubscribeUserAppViewsRequest {
                                    after: Some(cursor),
                                    wait_ms: 25000,
                                },
                            ),
                        ),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    let LocalDaemonResponse::UserAppViewsChanged { interactions, .. } = snapshot
                    else {
                        panic!("approval snapshot");
                    };
                    assert_eq!(interactions.len(), 1);
                    let id = interactions[0].id();
                    assert_eq!(
                        interactions[0].kernel_operation_id(),
                        Some("validation:view-approval")
                    );
                    let prompts = router.runtime_state.passkey_prompts_for("alice");
                    assert_eq!(prompts.len(), 1);
                    assert_eq!(prompts[0].session_id, "");
                    assert!(router.runtime_state.passkey_prompts_for("bob").is_empty());
                    assert!(request(&router, "bob", answer(id, None)).await.is_err());
                    assert!(request(&router, "alice", answer(id, None))
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("PASSKEY_REQUIRED"));
                    assert!(request(&router, "alice", answer(id, Some("wrong-fixture")))
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("PASSKEY_REJECTED"));
                    request(&router, "alice", answer(id, Some("fixture-passphrase")))
                        .await
                        .unwrap();
                    assert!(
                        request(&router, "alice", answer(id, Some("fixture-passphrase")))
                            .await
                            .is_err()
                    );
                    assert!(router.runtime_state.passkey_prompts_for("alice").is_empty());
                    tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        loop {
                            if store
                                .app_validation_status("alice", "installed", "view-approval")
                                .unwrap()
                                .unwrap()
                                .state
                                == ValidationState::Approved
                            {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    let receipt = EffectReceipt {
                        owner: "alice".into(),
                        installation: "installed".into(),
                        generation: 1,
                        action: "fixture_action".into(),
                        operation_id: "view-approval".into(),
                        digest,
                    };
                    let mut changed = receipt.clone();
                    changed.digest = "different-parameters".into();
                    assert!(store
                        .app_validation(ValidationCommand::Consume {
                            receipt: changed,
                            now_ms: now
                        })
                        .is_err());
                    store
                        .app_validation(ValidationCommand::Consume {
                            receipt: receipt.clone(),
                            now_ms: now,
                        })
                        .unwrap();
                    assert!(store
                        .app_validation(ValidationCommand::Consume {
                            receipt,
                            now_ms: now
                        })
                        .is_err());
                    let close = LocalDaemonRequest::CloseUserAppView(UserAppViewRequest {
                        view_id: view.view_id.clone(),
                    });
                    assert!(matches!(
                        request(&router, "bob", close.clone()).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    request(&router, "alice", close).await.unwrap();
                    assert!(matches!(
                        request(&router, "alice", call).await,
                        Err(DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        })
                    ));
                    let LocalDaemonResponse::UserAppViewsListed { views } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::ListUserAppViews(ListUserAppViewsRequest {}),
                    )
                    .await
                    .unwrap() else {
                        panic!("list");
                    };
                    assert!(views.is_empty());
                    assert!(
                        sessions.list_sessions().is_empty(),
                        "App lifecycle has no sessions"
                    );
                }))
                .catch_unwind()
                .await
            }));
            worker.shutdown_blocking();
            assert!(observed.was_reaped());
            if let Err(error) = outcome {
                std::panic::resume_unwind(error);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn user_app_view_detached_decision_uses_the_sessionless_reply_contract() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let sessions = app.session_state_store();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let receiver = router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            "",
            "alice",
            crate::session::RuntimeInteraction::for_kernel_operation(
                "detached-popup",
                "fixture:detached-popup",
                "Decide",
                "Fixture",
                vec![crate::session::RuntimeInteractionChoice::new(
                    "deny", "Deny", "deny", None,
                )],
            ),
        )
        .await
        .unwrap();
    let reply = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
        session_id: "".into(),
        interaction_id: "detached-popup".into(),
        choice_id: "deny".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    });
    assert!(request(&router, "bob", reply.clone()).await.is_err());
    let mut host = remote_command_for_request(&reply, Some("alice"));
    host.caller.connection_class = Some(KernelConnectionClass::Host);
    assert!(router.dispatch(host, reply.clone()).await.is_err());
    // The legacy reply promises a Session in its response. It must reject
    // an empty scope before consuming the detached decision.
    assert!(request(&router, "alice", reply).await.is_err());
    let reply =
        LocalDaemonRequest::AnswerUserDomainInteraction(AnswerUserDomainInteractionRequest {
            interaction_id: "detached-popup".into(),
            choice_id: "deny".into(),
            passkey: None,
            passkey_remember_minutes: None,
        });
    let decision_reply = |id: &str, choice: &str| {
        LocalDaemonRequest::AnswerUserDomainInteraction(AnswerUserDomainInteractionRequest {
            interaction_id: id.into(),
            choice_id: choice.into(),
            passkey: None,
            passkey_remember_minutes: None,
        })
    };
    let expected = serde_json::json!({
        "code": "user_domain_not_granted",
        "message": "User-domain request refused",
        "retryable": false,
    });
    for candidate in [reply.clone(), decision_reply("fabricated-decision", "deny")] {
        let error = request(&router, "bob", candidate).await.unwrap_err();
        let envelope = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(serde_json::to_value(envelope).unwrap(), expected);
    }
    // A wrong choice on the owner's live decision remains a validation error.
    let invalid = request(
        &router,
        "alice",
        decision_reply("detached-popup", "invalid"),
    )
    .await
    .unwrap_err();
    assert!(!matches!(invalid, DaemonError::UserDomainRefused { .. }));
    let mut host = remote_command_for_request(&reply, Some("alice"));
    host.caller.connection_class = Some(KernelConnectionClass::Host);
    assert!(matches!(
        router.dispatch(host, reply.clone()).await,
        Err(DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted
        })
    ));
    assert!(matches!(
        request(&router, "alice", reply).await.unwrap(),
        LocalDaemonResponse::UserDomainInteractionAnswered { .. }
    ));
    assert_eq!(receiver.await.unwrap().choice_id.as_deref(), Some("deny"));
    for owner in ["alice", "bob"] {
        let error = request(&router, owner, decision_reply("detached-popup", "deny"))
            .await
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(crate::transport::kernel_protocol::map_kernel_error(&error))
                .unwrap(),
            expected
        );
    }
    let mut critical = router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            "",
            "alice",
            crate::session::RuntimeInteraction::for_kernel_operation(
                "detached-critical",
                "fixture:critical",
                "Approve",
                "Fixture",
                vec![
                    crate::session::RuntimeInteractionChoice::new(
                        "approve", "Approve", "allow", None,
                    )
                    .requiring_passkey(),
                    crate::session::RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                ],
            ),
        )
        .await
        .unwrap();
    let missing_passkey = request(
        &router,
        "alice",
        decision_reply("detached-critical", "approve"),
    )
    .await
    .unwrap_err();
    assert!(!matches!(
        missing_passkey,
        DaemonError::UserDomainRefused { .. }
    ));
    assert!(missing_passkey.to_string().contains("PASSKEY_REQUIRED"));
    assert!(matches!(
        critical.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert!(sessions.list_sessions().is_empty());
}

#[test]
fn native_user_app_view_handoff_protocol_and_inspection_end_to_end() {
    std::thread::Builder::new()
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _entered = runtime.enter();
            let scratch = Scratch(std::env::temp_dir().join(format!(
                "chariox-handoff-e2e-{:016x}",
                rand::random::<u64>()
            )));
            std::fs::create_dir(&scratch.0).unwrap();
            let root = scratch.0.canonicalize().unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(root.join("history"));
            config.user_config_path = root.join("config.toml");
            config.local_socket_path = root.join("kernel.sock");
            config.user_config.state.path = Some(root.join("state.db").display().to_string());
            config.user_config.history.operational.path =
                Some(root.join("events.db").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(root.join("artifacts").display().to_string());
            config.user_config.artifacts.operational.index_path =
                Some(root.join("artifacts.db").display().to_string());
            let app = DaemonApp::bootstrap(config).unwrap();
            let store = app.durable_state_store();
            let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
            let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
            let fixture = Fixture::compile().unwrap();
            let package = verify(
                &bytes,
                &VerificationPolicy::new(LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
            )
            .unwrap();
            ReleaseStore::open_or_create(store.path())
                .unwrap()
                .stage(
                    &package,
                    &bytes,
                    StageBudget {
                        max_stage_bytes: 1024 * 1024,
                        reserved_bytes: 1024 * 1024,
                        host_reserve_bytes: 1024 * 1024,
                    },
                )
                .unwrap();
            let (process, observed) = fixture.spawn_blocking(Mode::ToolEcho, &package).unwrap();
            let (starting, _events) = crate::runtime::app_worker::AppWorkerOwner::start_blocking(
                process,
                &package,
                catalog,
                Arc::new(RejectBroker),
                PeerLimits::default(),
                runtime.handle().clone(),
            )
            .unwrap();
            let mut registered = starting
                .await_registered_blocking(std::time::Duration::from_secs(3))
                .unwrap();
            let proof = store
                .confirm_app_activation(
                    "alice",
                    registered.catalog().clone(),
                    registered.take_activation_budget().unwrap(),
                )
                .unwrap();
            let (worker, handle) = registered.activate_blocking(proof).unwrap();
            router
                .runtime_state
                .app_control()
                .publish_app_worker("alice", handle)
                .unwrap();
            let outcome = runtime.block_on(async {
                use futures_util::FutureExt;
                let outcome = std::panic::AssertUnwindSafe(async {
                    // 1. Open a ClientNative view and inspect it through InspectAppView.
                    let LocalDaemonResponse::UserAppViewOpened { view, .. } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
                            installation_id: "installed".into(),
                            host: Some(UserAppViewHost::ClientNative),
                        }),
                    )
                    .await
                    .unwrap() else {
                        panic!("expected UserAppViewOpened");
                    };
                    let inspect = LocalDaemonRequest::InspectAppView(InspectAppViewRequest {
                        session_id: String::new(),
                        target_id: Some(view.view_id.clone()),
                    });
                    assert!(
                        request(&router, "bob", inspect.clone()).await.is_err(),
                        "foreign owner must not inspect another owner's native view"
                    );
                    let LocalDaemonResponse::AppViewInspected {
                        installation_id,
                        target_id,
                        generation,
                        catalog_json,
                        ..
                    } = request(&router, "alice", inspect).await.unwrap()
                    else {
                        panic!("expected AppViewInspected for mounted native view");
                    };
                    assert_eq!(installation_id, "installed");
                    assert_eq!(target_id, view.view_id);
                    assert_eq!(generation, "1");
                    let parsed_catalog: serde_json::Value =
                        serde_json::from_str(&catalog_json).unwrap();
                    assert_eq!(parsed_catalog["state"]["value"]["host"], "client_native");

                    // 2. CallUserAppView with operation_id runs once, deduplicates on replay,
                    //    and persists a durable receipt queryable via GetAppViewOperation.
                    let op_call = LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                        view_id: view.view_id.clone(),
                        method: "echo".into(),
                        input: serde_json::json!({"text": "handoff-op"}),
                        operation_id: Some("op-1".into()),
                        scope_id: Some("scope-a".into()),
                        prepare_save: None,
                        expected_state_revision: None,
                        draft_ref: None,
                    });
                    let LocalDaemonResponse::UserAppViewCallResult {
                        result: Some(first_result),
                        error: None,
                    } = request(&router, "alice", op_call.clone()).await.unwrap()
                    else {
                        panic!("expected committed CallUserAppView");
                    };
                    assert_eq!(first_result, serde_json::json!({"ok": true}));
                    assert_eq!(observed.tool_invocations(), 1);
                    let LocalDaemonResponse::UserAppViewCallResult {
                        result: Some(deduped_result),
                        error: None,
                    } = request(&router, "alice", op_call).await.unwrap()
                    else {
                        panic!("expected deduplicated CallUserAppView");
                    };
                    assert_eq!(deduped_result, first_result);
                    assert_eq!(
                        observed.tool_invocations(),
                        1,
                        "replaying an admitted operation_id must not re-invoke the worker"
                    );
                    let LocalDaemonResponse::AppViewOperation {
                        receipt: Some(receipt),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::GetAppViewOperation(GetAppViewOperationRequest {
                            installation_id: "installed".into(),
                            scope_id: "scope-a".into(),
                            generation: 1,
                            operation_id: "op-1".into(),
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected persisted operation receipt");
                    };
                    assert_eq!(receipt["state"]["kind"], "committed");

                    // 2b. Verify receipt bypass requires BOTH verified Read effect AND idempotence:
                    //     an idempotent write (not classified as read-only) keeps a durable receipt
                    //     and deduplicates on replay; a verified read-only idempotent tool skips
                    //     receipt persistence through the real CallUserAppView router path.
                    router
                        .runtime_state
                        .app_control()
                        .user_views()
                        .remember_tool_read_classification(
                            "alice",
                            "installed",
                            1,
                            std::collections::HashSet::from(["echo_pure_read".to_owned()]),
                            std::collections::HashSet::from(["echo_pure_read".to_owned()]),
                        );
                    let idempotent_write_call =
                        LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                            view_id: view.view_id.clone(),
                            method: "echo".into(),
                            input: serde_json::json!({"text": "idempotent-write"}),
                            operation_id: Some("op-idempotent-write".into()),
                            scope_id: Some("scope-a".into()),
                            prepare_save: None,
                            expected_state_revision: None,
                            draft_ref: None,
                        });
                    let before_write_calls = observed.tool_invocations();
                    assert!(matches!(
                        request(&router, "alice", idempotent_write_call.clone())
                            .await
                            .unwrap(),
                        LocalDaemonResponse::UserAppViewCallResult {
                            result: Some(_),
                            error: None,
                        }
                    ));
                    assert_eq!(observed.tool_invocations(), before_write_calls + 1);
                    assert!(matches!(
                        request(&router, "alice", idempotent_write_call)
                            .await
                            .unwrap(),
                        LocalDaemonResponse::UserAppViewCallResult {
                            result: Some(_),
                            error: None,
                        }
                    ));
                    assert_eq!(
                        observed.tool_invocations(),
                        before_write_calls + 1,
                        "non-read-only tool must persist and deduplicate its receipt"
                    );
                    let LocalDaemonResponse::AppViewOperation {
                        receipt: Some(write_receipt),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::GetAppViewOperation(GetAppViewOperationRequest {
                            installation_id: "installed".into(),
                            scope_id: "scope-a".into(),
                            generation: 1,
                            operation_id: "op-idempotent-write".into(),
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected durable receipt for non-read-only tool");
                    };
                    assert_eq!(write_receipt["state"]["kind"], "committed");

                    // Now classify `echo` as verified read-only + idempotent and confirm a keyed
                    // call executes cleanly without persisting a handoff receipt.
                    router
                        .runtime_state
                        .app_control()
                        .user_views()
                        .remember_tool_read_classification(
                            "alice",
                            "installed",
                            1,
                            std::collections::HashSet::from(["echo".to_owned()]),
                            std::collections::HashSet::from(["echo".to_owned()]),
                        );
                    let pure_read_call =
                        LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                            view_id: view.view_id.clone(),
                            method: "echo".into(),
                            input: serde_json::json!({"text": "pure-read"}),
                            operation_id: Some("op-pure-read".into()),
                            scope_id: Some("scope-a".into()),
                            prepare_save: None,
                            expected_state_revision: None,
                            draft_ref: None,
                        });
                    assert!(matches!(
                        request(&router, "alice", pure_read_call).await.unwrap(),
                        LocalDaemonResponse::UserAppViewCallResult {
                            result: Some(_),
                            error: None,
                        }
                    ));
                    let LocalDaemonResponse::AppViewOperation {
                        receipt: pure_read_receipt,
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::GetAppViewOperation(GetAppViewOperationRequest {
                            installation_id: "installed".into(),
                            scope_id: "scope-a".into(),
                            generation: 1,
                            operation_id: "op-pure-read".into(),
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected AppViewOperation reply");
                    };
                    assert!(
                        pure_read_receipt.is_none(),
                        "verified read-only idempotent tool must bypass durable receipt persistence"
                    );
                    // Restore empty classification before the update handoff steps below.
                    router
                        .runtime_state
                        .app_control()
                        .user_views()
                        .remember_tool_read_classification(
                            "alice",
                            "installed",
                            1,
                            std::collections::HashSet::new(),
                            std::collections::HashSet::new(),
                        );

                    // 3. Entering PreparingUpdate wakes SubscribeUserAppViews with PrepareUpdate,
                    //    refuses unseen ordinary mutations with APP_UPDATE_PREPARING, accepts
                    //    AppViewPrepareReady, and delivers GenerationChanged on commit.
                    let LocalDaemonResponse::UserAppViewsChanged { cursor, .. } =
                        request(&router, "alice", snapshot()).await.unwrap()
                    else {
                        panic!("expected initial UserAppViewsChanged");
                    };
                    let waiter_router = router.clone();
                    let sub_waiter = tokio::spawn(async move {
                        request(
                            &waiter_router,
                            "alice",
                            LocalDaemonRequest::SubscribeUserAppViews(
                                SubscribeUserAppViewsRequest {
                                    after: Some(cursor),
                                    wait_ms: 5_000,
                                },
                            ),
                        )
                        .await
                    });
                    let handoff = router
                        .runtime_state
                        .app_control()
                        .handoff_handle()
                        .get_or_reopen()
                        .unwrap();
                    let now_ms = crate::session::unix_epoch_ms();
                    let (notice, _) = handoff
                        .begin_prepare_update_for_request(
                            "alice",
                            "installed",
                            2,
                            Some("req-update-2"),
                            now_ms,
                            None,
                        )
                        .unwrap();
                    let LocalDaemonResponse::UserAppViewsChanged {
                        cursor: prep_cursor,
                        handoffs,
                        ..
                    } = tokio::time::timeout(std::time::Duration::from_secs(3), sub_waiter)
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap()
                    else {
                        panic!("expected SubscribeUserAppViews wakeup on PrepareUpdate");
                    };
                    assert!(prep_cursor > cursor);
                    assert_eq!(handoffs.len(), 1);
                    assert_eq!(handoffs[0].kind, AppViewHandoffNoticeKind::PrepareUpdate);
                    assert_eq!(handoffs[0].handoff_id, notice.handoff_id);
                    assert_eq!(handoffs[0].participants, vec![view.view_id.clone()]);

                    // Unseen ordinary mutation during PreparingUpdate is refused without hitting worker.
                    let LocalDaemonResponse::UserAppViewCallResult {
                        result: None,
                        error: Some(refusal),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                            view_id: view.view_id.clone(),
                            method: "echo".into(),
                            input: serde_json::json!({"text": "blocked"}),
                            operation_id: Some("op-2".into()),
                            scope_id: Some("scope-a".into()),
                            prepare_save: None,
                            expected_state_revision: None,
                            draft_ref: None,
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected APP_UPDATE_PREPARING refusal");
                    };
                    assert_eq!(refusal.code, "APP_UPDATE_PREPARING");
                    assert_eq!(observed.tool_invocations(), 3);
                    let LocalDaemonResponse::AppViewOperation {
                        receipt: Some(refused_receipt),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::GetAppViewOperation(GetAppViewOperationRequest {
                            installation_id: "installed".into(),
                            scope_id: "scope-a".into(),
                            generation: 1,
                            operation_id: "op-2".into(),
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected persisted NotAdmitted receipt");
                    };
                    assert_eq!(refused_receipt["state"]["kind"], "not_admitted");
                    assert_eq!(refused_receipt["state"]["reason"], "APP_UPDATE_PREPARING");

                    // Non-meta call WITHOUT operation_id during PreparingUpdate is also refused.
                    let LocalDaemonResponse::UserAppViewCallResult {
                        result: None,
                        error: Some(unkeyed_refusal),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                            view_id: view.view_id.clone(),
                            method: "echo".into(),
                            input: serde_json::json!({"text": "unkeyed-blocked"}),
                            operation_id: None,
                            scope_id: None,
                            prepare_save: None,
                            expected_state_revision: None,
                            draft_ref: None,
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected APP_UPDATE_PREPARING refusal for unkeyed call");
                    };
                    assert_eq!(unkeyed_refusal.code, "APP_UPDATE_PREPARING");
                    assert_eq!(observed.tool_invocations(), 3);

                    // Omitting view_id while views participate is rejected so one window cannot
                    // prematurely close prepare-saves for another window.
                    assert!(matches!(
                        request(
                            &router,
                            "alice",
                            LocalDaemonRequest::AppViewPrepareReady(AppViewPrepareReadyRequest {
                                installation_id: "installed".into(),
                                handoff_id: notice.handoff_id.clone(),
                                view_id: None,
                                draft_ref: None,
                            }),
                        )
                        .await
                        .unwrap(),
                        LocalDaemonResponse::AppRequestFailed {
                            code: AppRequestErrorCode::InvalidRequest
                        }
                    ));

                    // Acknowledge prepareReady over the public protocol with the participating view_id.
                    let LocalDaemonResponse::AppViewPrepareReadyAck {
                        handoff_id,
                        remaining_views,
                        prepare_saves_closed,
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::AppViewPrepareReady(AppViewPrepareReadyRequest {
                            installation_id: "installed".into(),
                            handoff_id: notice.handoff_id.clone(),
                            view_id: Some(view.view_id.clone()),
                            draft_ref: None,
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected AppViewPrepareReadyAck");
                    };
                    assert_eq!(handoff_id, notice.handoff_id);
                    assert_eq!(remaining_views, 0);
                    assert!(prepare_saves_closed);
                    assert!(handoff
                        .check_quiescence_ready("alice", "installed", &notice.handoff_id)
                        .unwrap());

                    // Committing the handoff wakes SubscribeUserAppViews with GenerationChanged.
                    handoff
                        .commit_update("alice", "installed", &notice.handoff_id)
                        .unwrap();
                    let LocalDaemonResponse::UserAppViewsChanged {
                        cursor: commit_cursor,
                        handoffs,
                        ..
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::SubscribeUserAppViews(SubscribeUserAppViewsRequest {
                            after: Some(prep_cursor),
                            wait_ms: 1_000,
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected GenerationChanged notice");
                    };
                    assert!(commit_cursor > prep_cursor);
                    assert_eq!(handoffs.len(), 1);
                    assert_eq!(
                        handoffs[0].kind,
                        AppViewHandoffNoticeKind::GenerationChanged
                    );
                    assert_eq!(handoffs[0].next_generation.as_deref(), Some("2"));
                })
                .catch_unwind()
                .await;
                let _ = router.runtime_state.shutdown_cleanup().await;
                outcome
            });
            drop(worker);
            if let Err(payload) = outcome {
                std::panic::resume_unwind(payload);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn dropped_in_flight_keyed_view_call_settles_pending_receipt_via_drop_guard() {
    std::thread::Builder::new()
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _entered = runtime.enter();
            let scratch = Scratch(
                std::env::temp_dir()
                    .join(format!("chariox-drop-guard-{:016x}", rand::random::<u64>())),
            );
            std::fs::create_dir(&scratch.0).unwrap();
            let root = scratch.0.canonicalize().unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(root.join("history"));
            config.user_config_path = root.join("config.toml");
            config.local_socket_path = root.join("kernel.sock");
            config.user_config.state.path = Some(root.join("state.db").display().to_string());
            config.user_config.history.operational.path =
                Some(root.join("events.db").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(root.join("artifacts").display().to_string());
            config.user_config.artifacts.operational.index_path =
                Some(root.join("artifacts.db").display().to_string());
            let app = DaemonApp::bootstrap(config).unwrap();
            let store = app.durable_state_store();
            let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
            let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
            let fixture = Fixture::compile().unwrap();
            let package = verify(
                &bytes,
                &VerificationPolicy::new(LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
            )
            .unwrap();
            ReleaseStore::open_or_create(store.path())
                .unwrap()
                .stage(
                    &package,
                    &bytes,
                    StageBudget {
                        max_stage_bytes: 1024 * 1024,
                        reserved_bytes: 1024 * 1024,
                        host_reserve_bytes: 1024 * 1024,
                    },
                )
                .unwrap();
            let (process, observed) = fixture.spawn_blocking(Mode::ToolStall, &package).unwrap();
            let (starting, _events) = crate::runtime::app_worker::AppWorkerOwner::start_blocking(
                process,
                &package,
                catalog,
                Arc::new(RejectBroker),
                PeerLimits::default(),
                runtime.handle().clone(),
            )
            .unwrap();
            let mut registered = starting
                .await_registered_blocking(std::time::Duration::from_secs(3))
                .unwrap();
            let proof = store
                .confirm_app_activation(
                    "alice",
                    registered.catalog().clone(),
                    registered.take_activation_budget().unwrap(),
                )
                .unwrap();
            let (worker, handle) = registered.activate_blocking(proof).unwrap();
            router
                .runtime_state
                .app_control()
                .publish_app_worker("alice", handle)
                .unwrap();
            let outcome = runtime.block_on(async {
                use futures_util::FutureExt;
                let outcome = std::panic::AssertUnwindSafe(async {
                    let LocalDaemonResponse::UserAppViewOpened { view, .. } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
                            installation_id: "installed".into(),
                            host: Some(UserAppViewHost::ClientNative),
                        }),
                    )
                    .await
                    .unwrap() else {
                        panic!("expected UserAppViewOpened");
                    };
                    let call_router = router.clone();
                    let stalled = LocalDaemonRequest::CallUserAppView(CallUserAppViewRequest {
                        view_id: view.view_id.clone(),
                        method: "echo".into(),
                        input: serde_json::json!({"text": "drop-me"}),
                        operation_id: Some("op-dropped".into()),
                        scope_id: Some("scope-drop".into()),
                        prepare_save: None,
                        expected_state_revision: None,
                        draft_ref: None,
                    });
                    let handle =
                        tokio::spawn(async move { request(&call_router, "alice", stalled).await });
                    tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        while observed.tool_invocations() == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    handle.abort();
                    let _ = handle.await;
                    let LocalDaemonResponse::AppViewOperation {
                        receipt: Some(receipt),
                    } = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::GetAppViewOperation(GetAppViewOperationRequest {
                            installation_id: "installed".into(),
                            scope_id: "scope-drop".into(),
                            generation: 1,
                            operation_id: "op-dropped".into(),
                        }),
                    )
                    .await
                    .unwrap()
                    else {
                        panic!("expected settled receipt after dropped future");
                    };
                    assert_eq!(receipt["state"]["kind"], "update_preempted");
                    assert_eq!(receipt["state"]["reason"], "CALL_DROPPED_AMBIGUOUS");
                    assert_eq!(receipt["state"]["effect_none"], false);
                    let handoff = router
                        .runtime_state
                        .app_control()
                        .handoff_handle()
                        .get_or_reopen()
                        .unwrap();
                    assert_eq!(
                        handoff
                            .store()
                            .pending_count("alice", "installed", 1)
                            .unwrap(),
                        0
                    );
                })
                .catch_unwind()
                .await;
                let _ = router.runtime_state.shutdown_cleanup().await;
                outcome
            });
            drop(worker);
            if let Err(payload) = outcome {
                std::panic::resume_unwind(payload);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// What everybody reads about an App that does not fit this Chariox.
#[derive(Clone, Copy)]
struct VersionRefusal {
    /// The App contract the installed release is signed for.
    contract: u32,
    open_code: &'static str,
    agent_code: &'static str,
    lease_code: &'static str,
    /// Which side is behind, and the step that repairs it.
    says: [&'static str; 2],
    /// Words that would send the reader to the wrong side.
    never: &'static str,
}

#[test]
fn row_2350_outdated_contract_app_reports_update_required_for_views_and_agents() {
    installed_app_is_refused_everywhere(VersionRefusal {
        contract: 2,
        open_code: "app_update_required",
        agent_code: "APP_UPDATE_REQUIRED",
        lease_code: "app_update_required",
        says: ["This App needs an update", "Update it from the Store"],
        never: "Update Chariox",
    });
}

#[test]
fn row_2978_an_app_newer_than_chariox_asks_for_an_update_of_chariox() {
    installed_app_is_refused_everywhere(VersionRefusal {
        contract: chariox_app_package::v2::APP_CONTRACT_VERSION_V2 + 1,
        open_code: "APP_START_UPDATE_MACHINE",
        agent_code: "APP_START_UPDATE_MACHINE",
        lease_code: "app_install_package_incompatible_contract_app_newer",
        says: [
            "Chariox on this machine needs an update",
            "Update Chariox on this machine",
        ],
        never: "Store",
    });
}

fn installed_app_is_refused_everywhere(expected: VersionRefusal) {
    use futures_util::FutureExt;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    std::thread::Builder::new()
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _entered = runtime.enter();
            let scratch = crate::test_temp_dir::TestTempDir::new("app-version-refusal");
            let root = scratch.path().canonicalize().unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(root.join("history"));
            config.user_config_path = root.join("config.toml");
            config.local_socket_path = root.join("kernel.sock");
            let db_path = root.join("state.db");
            config.user_config.state.path = Some(db_path.display().to_string());
            config.user_config.history.operational.path =
                Some(root.join("events.db").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(root.join("artifacts").display().to_string());
            let mut app = DaemonApp::bootstrap(config).unwrap();
            let store = app.durable_state_store();
            crate::durable_state::app_state::fixture_staged_inbox_installation(&store, "alice");

            // Swap the staged archive to a package signed for the other contract from the same trusted publisher.
            let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
            let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(serde_json::json!({
                "schema": chariox_app_package::v2::APP_SCHEMA_V2,
                "appId": "com.example.docs",
                "version": "1.0.0",
                "publisher": { "id": "com.example", "keyId": "state-key", "name": "Example" },
                "appContractVersion": expected.contract,
                "resourcePolicy": "chariox.app.resources.v1",
                "brokerContract": "1.0.0",
                "requiredFeatures": ["node-v8"],
                "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
                "build": { "language": "javascript", "toolchain": "node-lts@22", "sdkVersion": "0.1.0" },
                "ui": { "entry": "ui/index.html" },
                "capabilities": {}
            }))
            .unwrap();
            manifest.required_features = manifest.derive_features();
            let files = std::collections::BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export default { register() {} };\n".to_vec(),
                ),
                ("ui/index.html".into(), b"<!doctype html><p>old</p>".to_vec()),
            ]);
            let old_contract_bytes = chariox_app_package::v2::pack(
                &manifest,
                &files,
                &key,
                &[],
                &chariox_app_package::Limits::default(),
            )
            .unwrap();
            let old_digest = store
                .active_app_release("alice", "installed")
                .unwrap()
                .binding()
                .package_digest()
                .to_owned();
            let new_hex = format!("{:x}", Sha256::digest(&old_contract_bytes));
            let new_digest = format!("sha256:{new_hex}");
            let releases_root = root.join(format!(
                "app-releases-{:x}",
                Sha256::digest(db_path.file_name().unwrap().as_encoded_bytes())
            ));
            let dir = releases_root.join(&new_hex);
            let archive_path = dir.join("envelope.cxapp");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::write(&archive_path, &old_contract_bytes).unwrap();
            std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o400))
                .unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE app_installations SET active_json = replace(active_json, ?1, ?2) WHERE installation_id = 'installed'",
                rusqlite::params![&old_digest, &new_digest],
            )
            .unwrap();
            conn.execute(
                "UPDATE app_installation_updates SET record_json = replace(record_json, ?1, ?2) WHERE installation_id = 'installed'",
                rusqlite::params![&old_digest, &new_digest],
            )
            .unwrap();
            conn.execute(
                "UPDATE app_installation_stage_trust SET package_digest = ?1 WHERE installation_id = 'installed'",
                rusqlite::params![&new_digest],
            )
            .unwrap();
            drop(conn);

            let session = app
                .sessions_mut()
                .create_session(
                    crate::session::CreateSessionRequest::new(
                        root.to_string_lossy(),
                        root.to_string_lossy(),
                    )
                    .with_owner_user_id("alice"),
                )
                .unwrap();
            let agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                        .with_owner_user_id("alice")
                        .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
                )
                .unwrap();
            let agent = app
                .agents_mut()
                .grant_extension(
                    agent.id(),
                    crate::extension::ExtensionGrant::app("installed"),
                )
                .unwrap();
            let run = launch_test_provider(
                &mut app,
                session.id(),
                agent.id(),
                "dev-stub",
                "dev-stub",
                "row2350-model",
            );
            let auth = run.runtime_mcp_auth_token().unwrap().to_string();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

            let outcome = runtime.block_on(async {
                let result = std::panic::AssertUnwindSafe(async {
                    // 1. Opening the App view returns a typed refusal.
                    let open_err = request(
                        &router,
                        "alice",
                        LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
                            installation_id: "installed".into(),
                            host: Some(UserAppViewHost::ClientNative),
                        }),
                    )
                    .await
                    .expect_err("opening the App view must be refused");
                    let mapped_open =
                        crate::transport::kernel_protocol::map_kernel_error(&open_err);
                    assert_eq!(mapped_open.code, expected.open_code);
                    assert!(!mapped_open.retryable);
                    assert!(
                        mapped_open.message.contains(expected.says[0])
                            && !mapped_open.message.contains(expected.never),
                        "expected plain update message on local WS wire, got: {}",
                        mapped_open.message
                    );
                    match open_err {
                        DaemonError::RelayTransport {
                            code,
                            message,
                            retryable,
                            ..
                        } => {
                            assert_eq!(code, expected.open_code);
                            assert!(!retryable);
                            assert!(
                                message.contains(expected.says[0]),
                                "expected plain update message, got: {message}"
                            );
                        }
                        other => panic!("expected RelayTransport refusal, got {other:?}"),
                    }

                    // 2. An agent granted this App sees the same plain reason and next step across
                    //    chariox.app_view_catalog, chariox.app_view_state, direct bound tool call,
                    //    and on-demand lease.
                    let catalog_reply = router
                        .runtime_state
                        .try_app_view_tool(&auth, "chariox.app_view_catalog", serde_json::json!({}))
                        .await
                        .expect("app_view_catalog must be handled")
                        .expect("app_view_catalog must return a result");
                    assert!(catalog_reply.ok);
                    let views = catalog_reply.payload["views"]
                        .as_array()
                        .expect("views array");
                    assert_eq!(views.len(), 1);
                    assert_eq!(views[0]["unavailable"]["code"], expected.agent_code);
                    let catalog_msg = views[0]["unavailable"]["message"].as_str().unwrap_or("");
                    assert!(
                        expected.says.iter().all(|part| catalog_msg.contains(part))
                            && !catalog_msg.contains(expected.never)
                            && !catalog_msg.contains("Ask the person"),
                        "expected actionable non-barrier update message in catalog, got: {catalog_msg}"
                    );

                    let state_reply = router
                        .runtime_state
                        .try_app_view_tool(
                            &auth,
                            "chariox.app_view_state",
                            serde_json::json!({ "view": "installed" }),
                        )
                        .await
                        .expect("app_view_state must be handled")
                        .expect("app_view_state must return a structured error");
                    assert!(!state_reply.ok);
                    assert_eq!(state_reply.payload["code"], expected.agent_code);
                    let state_msg = state_reply.payload["message"].as_str().unwrap_or("");
                    assert!(
                        expected.says.iter().all(|part| state_msg.contains(part))
                            && !state_msg.contains(expected.never)
                            && !state_msg.contains("Ask the person"),
                        "expected actionable non-barrier update message in state, got: {state_msg}"
                    );

                    let mut tool_hash = Sha256::new();
                    tool_hash.update(b"chariox.app-tool-name.v1\0");
                    for part in [b"installed".as_slice(), b"list".as_slice()] {
                        tool_hash.update((part.len() as u64).to_be_bytes());
                        tool_hash.update(part);
                    }
                    let tool_digest = format!("{:x}", tool_hash.finalize());
                    let tool_name = format!("app_list_{}", &tool_digest[..32]);
                    assert!(
                        chariox_app_runtime::app_catalog::is_installation_tool_name(
                            &tool_name,
                            "installed"
                        )
                    );
                    let direct_err = router
                        .runtime_state
                        .try_dispatch_app_runtime_tool_call(
                            &run,
                            &auth,
                            &tool_name,
                            serde_json::json!({}),
                        )
                        .await
                        .expect_err("direct bound App tool must be refused");
                    assert!(
                        direct_err.to_string().contains(expected.agent_code)
                            && expected
                                .says
                                .iter()
                                .all(|part| direct_err.to_string().contains(part))
                            && !direct_err.to_string().contains(expected.never)
                            && !direct_err.to_string().contains("Ask the person"),
                        "unexpected direct App tool error: {direct_err}"
                    );

                    let lease_err = router
                        .runtime_state
                        .app_lease_on_demand("alice", "installed")
                        .await
                        .err()
                        .expect("on-demand lease must be refused");
                    match lease_err {
                        DaemonError::RelayTransport { code, message, .. } => {
                            assert_eq!(code, expected.lease_code);
                            assert!(
                                expected.says.iter().all(|part| message.contains(part))
                                    && !message.contains(expected.never)
                                    && !message.contains("Ask the person"),
                                "unexpected lease error message: {message}"
                            );
                        }
                        other => panic!("expected RelayTransport refusal, got {other:?}"),
                    }
                })
                .catch_unwind()
                .await;
                let _ = router.runtime_state.shutdown_cleanup().await;
                result
            });
            if let Err(payload) = outcome {
                std::panic::resume_unwind(payload);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
