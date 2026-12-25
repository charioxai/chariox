use super::*;
use crate::durable_state::apps::AppRegistryMutation;
use crate::local::{AppInstallationRequest, ListAppInstallationsRequest, LocalDaemonResponse};
use chariox_app_runtime::installation::ReleaseMetadata;

#[tokio::test]
async fn request_decode_refusal_uses_existing_relay_message_field() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
    let sender = relay_crypto::generate_private_key_base64();
    let cache = Arc::new(CommandResultCache::default());
    for (payload, expected, suggests_upgrade) in [
        (
            br#"{"FutureRequest":{}}"#.as_slice(),
            "unknown request type `FutureRequest`",
            true,
        ),
        (
            br#"{"AcceptAppHostAction":{"session_id":"s","operation_id":17}}"#.as_slice(),
            "AcceptAppHostAction.operation_id: invalid type: integer `17`, expected a string",
            false,
        ),
        (
            br#"{"local_terminal_connect":17}"#.as_slice(),
            "local_terminal_connect: invalid type: integer `17`",
            false,
        ),
    ] {
        let encrypted =
            relay_crypto::encrypt_payload_for_peer(&sender, &receiver, payload).unwrap();
        let outcome = handle_daemon_request(
            &router,
            &AtomicU64::new(1),
            Some(caller("alice")),
            encrypted,
            &cache,
            &Default::default(),
            None,
        )
        .await;
        assert!(outcome.encrypted_response.is_none());
        let error = outcome.error.unwrap();
        assert_eq!(error.code, "invalid_request");
        assert!(!error.retryable);
        assert_eq!(
            error
                .message
                .contains("update the Chariox client or kernel"),
            suggests_upgrade,
            "{}",
            error.message
        );
        assert!(error.message.contains(expected), "{}", error.message);
    }
}

#[tokio::test]
async fn removed_request_over_relay_returns_decode_refusal_not_decrypt_prefix() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
    let sender = relay_crypto::generate_private_key_base64();
    let cache = Arc::new(CommandResultCache::default());

    let enveloped =
        br#"{"command_id":"cmd-old","request":{"RunShellCommand":{"command":"echo hi"}}}"#;
    let bare = br#"{"RunShellCommand":{"command":"echo hi"}}"#;
    let framed = crate::transport::framed_plaintext::frame(enveloped);

    for plaintext in [enveloped.as_slice(), bare.as_slice(), framed.as_slice()] {
        let encrypted =
            relay_crypto::encrypt_payload_for_peer(&sender, &receiver, plaintext).unwrap();
        let outcome = handle_daemon_request(
            &router,
            &AtomicU64::new(1),
            Some(caller("alice")),
            encrypted,
            &cache,
            &Default::default(),
            None,
        )
        .await;
        assert!(outcome.encrypted_response.is_none());
        let error = outcome.error.unwrap();
        assert_eq!(error.code, "invalid_request");
        assert!(!error.retryable);
        assert!(
            error.message.starts_with("invalid request: "),
            "decoded request refusal must not reuse the decrypt-failure prefix: {}",
            error.message
        );
        assert!(
            !error.message.starts_with("invalid relay request payload"),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains("unknown request type `RunShellCommand`")
                && error.message.contains("does not support this request")
                && error
                    .message
                    .contains("update the Chariox client or kernel"),
            "{}",
            error.message
        );
    }

    // A ciphertext encrypted to a different key (restarted kernel) still reports the decrypt-failure prefix.
    let wrong_receiver = relay_crypto::public_key_from_private_key_base64(
        &relay_crypto::generate_private_key_base64(),
    )
    .unwrap();
    let wrong_key_payload =
        relay_crypto::encrypt_payload_for_peer(&sender, &wrong_receiver, enveloped).unwrap();
    let outcome = handle_daemon_request(
        &router,
        &AtomicU64::new(2),
        Some(caller("alice")),
        wrong_key_payload,
        &cache,
        &Default::default(),
        None,
    )
    .await;
    assert!(outcome.encrypted_response.is_none());
    let error = outcome.error.unwrap();
    assert_eq!(error.code, "invalid_request");
    assert!(!error.retryable);
    assert!(
        error.message.starts_with("invalid relay request payload: "),
        "{}",
        error.message
    );
    assert!(error.message.contains("aead::Error"), "{}", error.message);
}

struct TestRoot(std::path::PathBuf);

impl TestRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "chariox-app-relay-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(std::fs::canonicalize(path).unwrap())
    }

    fn config(&self) -> crate::DaemonConfig {
        let mut config = crate::DaemonConfig::for_tests();
        // MP-08 / MP-10 / MP-11: Alice owns this kernel; Bob is a collaborator over the relay.
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay".into(),
            user_id: "alice".into(),
            realm_id: "test".into(),
            ..Default::default()
        });
        config.user_config.state.path = Some(self.0.join("state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(self.0.join("history.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(self.0.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(self.0.join("artifacts.db").display().to_string());
        config.with_session_history_root(self.0.join("sessions"))
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn caller(owner: &str) -> RelayCallerIdentity {
    RelayCallerIdentity {
        realm_id: "test".into(),
        subject: format!("client-{owner}"),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some(owner.into()),
        public_key_thumbprint: None,
    }
}

/// What another kernel of the owner answers a request forwarded under `grant_id`: its response,
/// or the code of its refusal.
pub(crate) async fn forwarded_answer(
    router: &CommandRouter,
    owner: &str,
    grant_id: &str,
    command_id: &str,
    request: LocalDaemonRequest,
) -> Result<serde_json::Value, String> {
    forwarded_answer_asked(router, owner, grant_id, command_id, false, request).await
}

/// The same, with the origin's word whether the person asked the agent there.
pub(crate) async fn forwarded_answer_asked(
    router: &CommandRouter,
    owner: &str,
    grant_id: &str,
    command_id: &str,
    person_asked: bool,
    request: LocalDaemonRequest,
) -> Result<serde_json::Value, String> {
    let outcome = dispatch_on_behalf_of(
        router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(Some(caller(owner)))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
        request,
        Some(command_id.to_owned()),
        &CommandResultCache::default(),
        &crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked,
        },
        "paired-gateway-key",
    )
    .await;
    match outcome {
        RelayDispatchOutcome::Response(value) => Ok(value),
        RelayDispatchOutcome::RelayError(error) => Err(error.code),
    }
}

async fn dispatch(
    router: &CommandRouter,
    cache: &CommandResultCache,
    owner: Option<&str>,
    request: LocalDaemonRequest,
    command_id: &str,
) -> LocalDaemonResponse {
    let result = dispatch_relay_client_request(
        router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(owner.map(caller)),
        request,
        Some(command_id.into()),
        cache,
        false,
    )
    .await;
    match result {
        RelayDispatchOutcome::Response(value) => serde_json::from_value(value).unwrap(),
        RelayDispatchOutcome::RelayError(_) => panic!("unexpected relay transport error"),
    }
}

/// MP-08 / MP-10 / MP-11: kernel-global requests are the kernel owner's; another relay user (or
/// one without an identity) is refused before any App rule runs.
async fn refused(
    router: &CommandRouter,
    cache: &CommandResultCache,
    user: Option<&str>,
    request: LocalDaemonRequest,
    command_id: &str,
) {
    let outcome = dispatch_relay_client_request(
        router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(user.map(caller)),
        request,
        Some(command_id.into()),
        cache,
        false,
    )
    .await;
    assert!(
        matches!(&outcome, RelayDispatchOutcome::RelayError(error) if error.message.contains("outside a room")),
        "{user:?} was not refused outside a room"
    );
}

#[tokio::test]
async fn app_relay_replays_reauthorize_the_owner_and_read_current_installations() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let store = app.durable_state_store();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let list = LocalDaemonRequest::ListAppInstallations(ListAppInstallationsRequest {
        session_id: None,
        after: None,
        limit: None,
    });
    let empty = LocalDaemonResponse::AppInstallationsListed {
        installations: vec![],
        next_cursor: None,
        builtin_apps_missing: None,
    };
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), list.clone(), "list").await,
        empty
    );
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::CreateAndStage {
                installation_id: "todo-alice".into(),
                release: ReleaseMetadata {
                    app_id: "com.chariox.todo".into(),
                    version: "1.0.0".into(),
                    publisher_id: "publisher".into(),
                    package_digest: format!("sha256:{:064x}", 1),
                    schema_version: 1,
                    capabilities_digest: format!("sha256:{:064x}", 2),
                    catalog_digest: format!("sha256:{:064x}", 3),
                    view_digest: format!("sha256:{:064x}", 4),
                    display_name: None,
                    icon: None,
                    window_mode: None,
                    links: Vec::new(),
                    has_view: true,
                },
                now_ms: 1,
            },
        )
        .unwrap();
    let current = dispatch(&router, &cache, Some("alice"), list.clone(), "list").await;
    assert!(
        matches!(current, LocalDaemonResponse::AppInstallationsListed { installations, .. } if installations.len() == 1)
    );
    // Same command ID/body reaches authorization, even after Alice's success.
    refused(&router, &cache, Some("bob"), list.clone(), "list").await;
    refused(&router, &cache, None, list, "list").await;
    for request in [
        LocalDaemonRequest::GetAppInstallation(AppInstallationRequest {
            installation_id: "todo-alice".into(),
        }),
        LocalDaemonRequest::GetAppInstallationJournal(AppInstallationRequest {
            installation_id: "todo-alice".into(),
        }),
    ] {
        let own = dispatch(&router, &cache, Some("alice"), request.clone(), "same-id").await;
        assert!(!matches!(own, LocalDaemonResponse::AppRequestFailed { .. }));
        refused(&router, &cache, Some("bob"), request, "same-id").await;
    }
}

#[tokio::test]
async fn app_relay_upload_replays_preserve_owner_offset_and_abort_receipt() {
    use crate::local::{
        AppPackageUploadPhase, AppPackageUploadRequest, BeginAppPackageUploadRequest,
        PutAppPackageUploadChunkRequest,
    };
    use sha2::{Digest, Sha256};
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let digest = format!("sha256:{:x}", Sha256::digest(b"test"));
    let begin = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
        request_id: "same-retry-id".into(),
        expected_size: 4,
        sha256: digest.clone(),
    });
    let LocalDaemonResponse::AppPackageUploadStatus { upload: alice } =
        dispatch(&router, &cache, Some("alice"), begin.clone(), "begin").await
    else {
        panic!("upload should begin")
    };
    refused(&router, &cache, Some("bob"), begin.clone(), "begin").await;
    let status = LocalDaemonRequest::GetAppPackageUpload(AppPackageUploadRequest {
        handle: alice.handle.clone(),
    });
    let abort = LocalDaemonRequest::AbortAppPackageUpload(AppPackageUploadRequest {
        handle: alice.handle.clone(),
    });
    let chunk = LocalDaemonRequest::PutAppPackageUploadChunk(PutAppPackageUploadChunkRequest {
        handle: alice.handle.clone(),
        offset: 0,
        data_base64: "dGVzdA==".into(),
        chunk_sha256: digest,
    });
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), status.clone(), "status").await,
        LocalDaemonResponse::AppPackageUploadStatus {
            upload: alice.clone()
        }
    );
    for request in [status.clone(), chunk.clone(), abort.clone()] {
        refused(&router, &cache, Some("bob"), request, "foreign").await;
    }
    refused(&router, &cache, None, begin.clone(), "begin").await;
    let mut complete = alice.clone();
    complete.accepted_bytes = 4;
    let expected = LocalDaemonResponse::AppPackageUploadStatus {
        upload: complete.clone(),
    };
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), chunk.clone(), "chunk").await,
        expected
    );
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), chunk, "chunk").await,
        expected
    );
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), status.clone(), "status").await,
        expected
    );
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), begin.clone(), "begin").await,
        expected
    );
    // The same local command path observes the bytes accepted through RelayClient.
    let mut local_caller = KernelCaller::for_source(&KernelCommandSource::LocalIpc);
    local_caller.user_id = Some("alice".into());
    let command = KernelCommand::from_local_request_with_caller(
        "local-status",
        KernelCommandSource::LocalIpc,
        local_caller,
        None,
        None,
        &status,
    );
    assert_eq!(router.dispatch(command, status).await.unwrap(), expected);
    complete.phase = AppPackageUploadPhase::Aborted;
    let aborted = dispatch(&router, &cache, Some("alice"), abort, "abort").await;
    let LocalDaemonResponse::AppPackageUploadStatus { upload } = &aborted else {
        panic!("abort should answer the upload status: {aborted:?}")
    };
    // The aborted receipt answers retries for a minute, not the upload's TTL.
    assert!(upload.expires_at_ms < complete.expires_at_ms);
    complete.expires_at_ms = upload.expires_at_ms;
    assert_eq!(
        aborted,
        LocalDaemonResponse::AppPackageUploadStatus { upload: complete }
    );
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), begin, "begin").await,
        aborted
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn app_worker_and_automation_requests_are_owner_scoped_and_need_no_worker() {
    use crate::local::{
        AppRequestErrorCode, AppWorkerPhase, AppWorkerRequest, ConfigureAppAutomationRequest,
        DisableAppAutomationRequest,
    };
    use chariox_app_package::{verify, VerificationPolicy};
    use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};
    let root = TestRoot::new();
    let workspace = crate::test_support::TestWorktree::new("app-automation-session");
    let mut app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_owner_user_id("bob"))
        .unwrap();
    let store = app.durable_state_store();
    // An active, trusted, never-started installation with its stored release.
    crate::durable_state::app_state::fixture_event_catalog(&store);
    let (bytes, publisher) = crate::durable_state::app_state::fixture_event_package();
    let verified = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let budget = StageBudget {
        max_stage_bytes: 1024 * 1024,
        reserved_bytes: 1024 * 1024,
        host_reserve_bytes: 1024 * 1024,
    };
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(&verified, &bytes, budget)
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
    let worker = LocalDaemonRequest::GetAppWorker(AppWorkerRequest {
        installation_id: "installed".into(),
    });
    let LocalDaemonResponse::AppWorker { worker: status } =
        dispatch(&router, &cache, Some("alice"), worker.clone(), "worker").await
    else {
        panic!("Alice reads her worker status")
    };
    assert_eq!(status.phase, AppWorkerPhase::NotStarted);
    assert!(status.enabled);
    refused(&router, &cache, Some("bob"), worker.clone(), "worker").await;
    refused(&router, &cache, None, worker, "worker").await;
    // A user stop is recorded without a running worker and disables on-demand use.
    let stop = LocalDaemonRequest::ControlAppWorker(crate::local::ControlAppWorkerRequest {
        installation_id: "installed".into(),
        action: crate::local::AppWorkerAction::Stop,
    });
    let LocalDaemonResponse::AppWorker { worker: stopped } =
        dispatch(&router, &cache, Some("alice"), stop.clone(), "stop").await
    else {
        panic!("Alice stops her App")
    };
    assert_eq!(stopped.phase, AppWorkerPhase::Stopped);
    assert!(!stopped.enabled);
    refused(&router, &cache, Some("bob"), stop, "stop").await;
    // Automations are durable configuration: no running worker is needed.
    let list = LocalDaemonRequest::ListAppAutomations(crate::local::ListAppAutomationsRequest {
        session_id: None,
        installation_id: "installed".into(),
    });
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), list.clone(), "list").await,
        LocalDaemonResponse::AppAutomations {
            installation_id: "installed".into(),
            automations: vec![],
        }
    );
    refused(&router, &cache, Some("bob"), list, "list").await;
    // Errors keep their meaning instead of collapsing into Conflict.
    let disable = |expected_revision| {
        LocalDaemonRequest::DisableAppAutomation(DisableAppAutomationRequest {
            session_id: None,
            installation_id: "installed".into(),
            automation_id: "missing".into(),
            expected_revision,
        })
    };
    // A stale or unknown revision fails the compare-and-set: retryable Conflict.
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), disable(1), "disable-1").await,
        failed(AppRequestErrorCode::Conflict)
    );
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), disable(0), "disable-0").await,
        failed(AppRequestErrorCode::InvalidRequest)
    );
    let configure = |session_id: &str| {
        LocalDaemonRequest::ConfigureAppAutomation(ConfigureAppAutomationRequest {
            installation_id: "installed".into(),
            automation_id: "reminders".into(),
            expected_revision: 0,
            event_name: "missing_event".into(),
            session_id: session_id.into(),
            publication_ref: "missing".into(),
            queue_ref: None,
            scheduled: true,
        })
    };
    // The Room-membership gate runs first: an unknown session is a relay error.
    let RelayDispatchOutcome::RelayError(unknown) = dispatch_relay_client_request(
        &router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(Some(caller("alice"))),
        configure("missing-session"),
        Some("configure-missing-session".into()),
        &cache,
        false,
    )
    .await
    else {
        panic!("an unknown session is refused before the App request runs")
    };
    assert_eq!(unknown.code, "session_not_found");
    // Bob is a member of the session but does not own the installation.
    assert_eq!(
        dispatch(
            &router,
            &cache,
            Some("bob"),
            configure(session.id()),
            "configure"
        )
        .await,
        failed(AppRequestErrorCode::NotFound)
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn uninstall_is_owner_scoped_generation_checked_and_deactivates() {
    use crate::local::{AppRequestErrorCode, UninstallAppRequest};
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_event_catalog(&store);
    let generation = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .generation
        .to_string();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let uninstall_with = |expected_generation: &str, delete_data| {
        LocalDaemonRequest::UninstallApp(UninstallAppRequest {
            installation_id: "installed".into(),
            expected_generation: expected_generation.into(),
            delete_data,
        })
    };
    let uninstall = |expected_generation: &str| uninstall_with(expected_generation, false);
    let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
    refused(
        &router,
        &cache,
        Some("bob"),
        uninstall(&generation),
        "u-bob",
    )
    .await;
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), uninstall("999"), "u-stale").await,
        failed(AppRequestErrorCode::Conflict)
    );
    // A stale uninstall has no side effect: the App is not user-stopped.
    let worker = LocalDaemonRequest::GetAppWorker(crate::local::AppWorkerRequest {
        installation_id: "installed".into(),
    });
    let LocalDaemonResponse::AppWorker { worker } =
        dispatch(&router, &cache, Some("alice"), worker, "u-worker").await
    else {
        panic!("worker status")
    };
    assert_eq!(worker.phase, crate::local::AppWorkerPhase::NotStarted);
    assert!(worker.enabled);
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), uninstall("x"), "u-bad").await,
        failed(AppRequestErrorCode::InvalidRequest)
    );
    let LocalDaemonResponse::AppInstallation { installation } = dispatch(
        &router,
        &cache,
        Some("alice"),
        uninstall(&generation),
        "u-ok",
    )
    .await
    else {
        panic!("Alice uninstalls her App")
    };
    assert!(installation.active_release.is_none());
    assert!(installation.data_kept);
    assert_ne!(installation.generation, generation);
    // Uninstalling again with delete_data deletes the kept data (protocol 363).
    store
        .append_app_log("alice", "installed", "info", "kept", &serde_json::json!({}))
        .unwrap();
    let delete = dispatch(
        &router,
        &cache,
        Some("alice"),
        uninstall_with(&installation.generation, true),
        "u-delete",
    )
    .await;
    // No engine has allocated private files in this fixture. Forgetting data
    // must succeed without requiring a legacy helper on a v2-only host.
    let LocalDaemonResponse::AppInstallation { installation } = delete else {
        panic!("Alice deletes the kept data")
    };
    assert!(!installation.data_kept);
    assert!(store
        .app_logs("alice", "installed", 0, 10)
        .unwrap()
        .is_empty());
    // The successful uninstall stopped the App first.
    let worker = LocalDaemonRequest::GetAppWorker(crate::local::AppWorkerRequest {
        installation_id: "installed".into(),
    });
    let LocalDaemonResponse::AppWorker { worker } =
        dispatch(&router, &cache, Some("alice"), worker, "u-worker-after").await
    else {
        panic!("worker status")
    };
    assert!(!worker.enabled);
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn app_logs_are_owner_scoped_and_page_by_sequence() {
    use crate::local::GetAppLogsRequest;
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_event_catalog(&store);
    for message in ["one", "two", "three"] {
        store
            .append_app_log(
                "alice",
                "installed",
                "info",
                message,
                &serde_json::json!({}),
            )
            .unwrap();
    }
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let logs = |after: Option<&str>| {
        LocalDaemonRequest::GetAppLogs(GetAppLogsRequest {
            installation_id: "installed".into(),
            after_sequence: after.map(str::to_owned),
            limit: Some(2),
        })
    };
    let LocalDaemonResponse::AppLogs { entries, .. } =
        dispatch(&router, &cache, Some("alice"), logs(None), "logs-1").await
    else {
        panic!("Alice reads her App's log")
    };
    assert_eq!(
        entries
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    let LocalDaemonResponse::AppLogs { entries: rest, .. } = dispatch(
        &router,
        &cache,
        Some("alice"),
        logs(Some(&entries[1].sequence)),
        "logs-2",
    )
    .await
    else {
        panic!("next page")
    };
    assert_eq!(
        rest.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
        ["three"]
    );
    refused(&router, &cache, Some("bob"), logs(None), "logs-bob").await;
}

#[test]
fn app_uninstall_replay_returns_receipt_without_second_generation_change() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(uninstall_replay());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn uninstall_replay() {
    use crate::local::UninstallAppRequest;
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let store = app.durable_state_store();
    store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::CreateAndStage {
                installation_id: "todo-alice".into(),
                release: ReleaseMetadata {
                    app_id: "com.chariox.todo".into(),
                    version: "1.0.0".into(),
                    publisher_id: "publisher".into(),
                    package_digest: format!("sha256:{:064x}", 1),
                    schema_version: 1,
                    capabilities_digest: format!("sha256:{:064x}", 2),
                    catalog_digest: format!("sha256:{:064x}", 3),
                    view_digest: format!("sha256:{:064x}", 4),
                    display_name: None,
                    icon: None,
                    window_mode: None,
                    links: Vec::new(),
                    has_view: true,
                },
                now_ms: 1,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let request = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "todo-alice".into(),
        expected_generation: "0".into(),
        delete_data: false,
    });
    let first = dispatch(
        &router,
        &cache,
        Some("alice"),
        request.clone(),
        "uninstall-once",
    )
    .await;
    assert!(
        matches!(&first, LocalDaemonResponse::AppInstallation { .. }),
        "{first:?}"
    );
    let generation = store
        .get_app_installation("alice", "todo-alice")
        .unwrap()
        .generation;
    assert_eq!(
        dispatch(
            &router,
            &cache,
            Some("alice"),
            request.clone(),
            "uninstall-once"
        )
        .await,
        first
    );
    assert_eq!(
        store
            .get_app_installation("alice", "todo-alice")
            .unwrap()
            .generation,
        generation
    );
    // Owner authorization still runs before receipt lookup.
    refused(&router, &cache, None, request.clone(), "uninstall-once").await;
    refused(&router, &cache, Some("bob"), request, "uninstall-once").await;
    let new = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "todo-alice".into(),
        expected_generation: generation.to_string(),
        delete_data: false,
    });
    assert!(matches!(
        dispatch(&router, &cache, Some("alice"), new, "uninstall-again").await,
        LocalDaemonResponse::AppInstallation { .. }
    ));
    assert!(
        store
            .get_app_installation("alice", "todo-alice")
            .unwrap()
            .generation
            > generation
    );
}

#[test]
fn rejected_app_requests_cannot_exhaust_another_owners_receipts() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(rejected_app_requests());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn rejected_app_requests() {
    use crate::local::{AppWorkerAction, ControlAppWorkerRequest, UninstallAppRequest};
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    crate::durable_state::app_state::fixture_event_catalog(&app.durable_state_store());
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    for n in 0..crate::runtime_transport::COMMAND_RESULT_CACHE_LIMIT {
        let request = if n % 2 == 0 {
            LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
                installation_id: "nonexistent".into(),
                action: AppWorkerAction::Restart,
            })
        } else {
            LocalDaemonRequest::UninstallApp(UninstallAppRequest {
                installation_id: "installed".into(),
                expected_generation: "1".into(),
                delete_data: false,
            })
        };
        refused(
            &router,
            &cache,
            Some("bob"),
            request,
            &format!("rejected-{n}"),
        )
        .await;
    }
    let stop = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
        installation_id: "installed".into(),
        action: AppWorkerAction::Stop,
    });
    let stopped = dispatch(
        &router,
        &cache,
        Some("alice"),
        stop.clone(),
        "authorized-stop",
    )
    .await;
    assert!(matches!(&stopped, LocalDaemonResponse::AppWorker { .. }));
    // A previously authorized receipt remains replayable while fresh App I/O
    // admission is exhausted. No ownership/generation operation runs again.
    let state = router.runtime_state();
    let mut permits = Vec::new();
    while let Ok(permit) = state.app_control().try_admit() {
        permits.push(permit);
    }
    assert!(!permits.is_empty());
    assert_eq!(
        dispatch(&router, &cache, Some("alice"), stop, "authorized-stop").await,
        stopped
    );
}

/// V-RUN-03: exercise durable restart admission through the shared relay status
/// response without spawning a provider, App worker, or live kernel service.
#[tokio::test]
async fn app_quarantine_status_survives_the_relay_boundary_and_explicit_start_clears_it() {
    use crate::{
        durable_state::app_worker_lifecycle::{LifecycleStoreError, WorkerPhase},
        local::{AppWorkerPhase, AppWorkerRequest},
        runtime::app_operation_budget::AppOperationBudget,
    };
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_event_catalog(&store);
    crate::durable_state::app_state::fixture_copy_installation(
        &store,
        "alice",
        "neighbour",
        "fixture-deployment",
        crate::durable_state::app_state::fixture_event_package(),
    );
    let budget = || AppOperationBudget::from_supervisor(|| false);
    let neighbour = store
        .claim_active_app_start("alice", "neighbour", "neighbour", false, budget())
        .unwrap();
    store
        .record_app_worker(&neighbour, WorkerPhase::Running, true, None, budget())
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let worker_request = |id: &str| {
        LocalDaemonRequest::GetAppWorker(AppWorkerRequest {
            installation_id: id.into(),
        })
    };
    for failures in 1..=4 {
        let attempt = format!("failure-{failures}");
        let admission = store
            .claim_active_app_start("alice", "installed", &attempt, failures > 1, budget())
            .unwrap();
        store
            .record_app_worker(
                &admission,
                WorkerPhase::Failed,
                true,
                Some("app_worker_exited"),
                budget(),
            )
            .unwrap();
        let LocalDaemonResponse::AppWorker { worker } = dispatch(
            &router,
            &cache,
            Some("alice"),
            worker_request("installed"),
            &attempt,
        )
        .await
        else {
            panic!("worker status must cross the relay boundary")
        };
        assert_eq!(
            worker.phase,
            if failures == 4 {
                AppWorkerPhase::Quarantined
            } else {
                AppWorkerPhase::Failed
            }
        );
        assert_eq!(worker.failure.as_deref(), Some("app_worker_exited"));
        assert!(worker.enabled);
        assert_eq!(
            store
                .app_worker_status("alice", "installed")
                .unwrap()
                .unwrap()
                .failures,
            failures
        );
        // Backdate the completed failure to avoid sleeping through the backoff.
        // Failure four must still refuse recovery even after that delay expires.
        rusqlite::Connection::open(store.path())
            .unwrap()
            .execute(
                "UPDATE app_worker_lifecycle SET updated_ms=0 WHERE installation_id='installed'",
                [],
            )
            .unwrap();
    }
    assert!(matches!(
        store.claim_active_app_start("alice", "installed", "automatic", true, budget()),
        Err(LifecycleStoreError::Stopped)
    ));
    let LocalDaemonResponse::AppWorker { worker } = dispatch(
        &router,
        &cache,
        Some("alice"),
        worker_request("neighbour"),
        "neighbour",
    )
    .await
    else {
        panic!("neighbour status must remain available")
    };
    assert_eq!(worker.phase, AppWorkerPhase::Running);
    assert!(worker.enabled);
    assert!(worker.failure.is_none());
    // The existing explicit start admission, unlike recovery, clears failures.
    let recovered = store
        .claim_active_app_start("alice", "installed", "explicit-start", false, budget())
        .unwrap();
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .failures,
        0
    );
    let LocalDaemonResponse::AppWorker { worker } = dispatch(
        &router,
        &cache,
        Some("alice"),
        worker_request("installed"),
        "starting",
    )
    .await
    else {
        panic!("explicit start status must be visible")
    };
    assert_eq!(worker.phase, AppWorkerPhase::Starting);
    assert!(worker.failure.is_none());
    store
        .record_app_worker(&recovered, WorkerPhase::Running, true, None, budget())
        .unwrap();
    let LocalDaemonResponse::AppWorker { worker } = dispatch(
        &router,
        &cache,
        Some("alice"),
        worker_request("installed"),
        "recovered",
    )
    .await
    else {
        panic!("recovered status must be visible")
    };
    assert_eq!(worker.phase, AppWorkerPhase::Running);
    assert!(worker.failure.is_none());
}

#[test]
fn full_receipt_journal_uninstalls_and_fences_replayed_generation() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    use crate::local::{
                        AppRequestErrorCode, AppWorkerAction, ControlAppWorkerRequest,
                        UninstallAppRequest,
                    };
                    use crate::runtime::command::KernelCommand;
                    let root = TestRoot::new();
                    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
                    let store = app.durable_state_store();
                    crate::durable_state::app_state::fixture_event_catalog(&store);
                    let router = CommandRouter::with_interactive_capacity(
                        Arc::new(tokio::sync::Mutex::new(app)),
                        8,
                    );
                    let state = router.runtime_state();
                    let cache = CommandResultCache::default();
                    let restart = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
                        installation_id: "installed".into(),
                        action: AppWorkerAction::Restart,
                    });
                    for n in 0..crate::runtime_transport::COMMAND_RESULT_CACHE_LIMIT {
                        let input = KernelCommand::from_local_request(
                            format!("fill-{n}"),
                            None,
                            None,
                            &restart,
                        );
                        state
                            .app_control()
                            .execute_once("alice", &input, &restart, || async {
                                LocalDaemonResponse::AppRequestFailed {
                                    code: AppRequestErrorCode::Busy,
                                }
                            })
                            .await;
                    }
                    let generation = store
                        .get_app_installation("alice", "installed")
                        .unwrap()
                        .generation;
                    let uninstall = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
                        installation_id: "installed".into(),
                        expected_generation: generation.to_string(),
                        delete_data: false,
                    });
                    refused(
                        &router,
                        &cache,
                        Some("bob"),
                        uninstall.clone(),
                        "uninstall-full",
                    )
                    .await;
                    let result = dispatch(
                        &router,
                        &cache,
                        Some("alice"),
                        uninstall.clone(),
                        "uninstall-full",
                    )
                    .await;
                    assert!(
                        matches!(result, LocalDaemonResponse::AppInstallation { .. }),
                        "{result:?}"
                    );
                    let removed = store.get_app_installation("alice", "installed").unwrap();
                    assert!(removed.active.is_none());
                    assert!(removed.generation > generation);
                    let stopped = store
                        .app_worker_status("alice", "installed")
                        .unwrap()
                        .unwrap();
                    assert!(!stopped.desired_running);
                    assert_eq!(
                        dispatch(&router, &cache, Some("alice"), uninstall, "uninstall-full").await,
                        LocalDaemonResponse::AppRequestFailed {
                            code: AppRequestErrorCode::Conflict
                        }
                    );
                    assert_eq!(
                        store
                            .get_app_installation("alice", "installed")
                            .unwrap()
                            .generation,
                        removed.generation
                    );
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn md3_browser_relay_replay_binds_user_and_rechecks_admission() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let request = LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
        command: crate::local::KernelBrowserCommand::Open {
            url: "about:blank".into(),
            mirror_subscribe: None,
        },
    });
    let command = KernelCommand::from_local_request_with_caller(
        "browser-retry",
        KernelCommandSource::RelayClient,
        KernelCaller::from_relay_identity(caller("alice")),
        None,
        None,
        &request,
    );
    let revision = router
        .runtime_state()
        .kernel_browser_receipt_revision(&command, &request)
        .unwrap();
    let fingerprint = CommandFingerprint::from_command_and_request(&command, &request)
        .with_browser_protection_revision(revision);
    assert!(matches!(
        cache.reserve("browser-retry", &fingerprint).await,
        CommandReservation::Dispatch
    ));
    let response = serde_json::json!({"KernelBrowser":{"result":{"tab_id":"alice-private-tab"}}});
    cache
        .complete(
            "browser-retry".into(),
            fingerprint,
            &KernelOutgoingFrame::Response {
                kernel: None,
                request_id: "browser-retry".into(),
                response: Box::new(Some(response.clone())),
                error: None,
            },
        )
        .await;
    let sequence = AtomicU64::new(1);
    let replay = |identity| {
        dispatch_relay_client_request(
            &router,
            &sequence,
            KernelCaller::for_relay_request(identity),
            request.clone(),
            Some("browser-retry".into()),
            &cache,
            false,
        )
    };
    // Same admitted caller gets the original receipt, so an open/input is not repeated.
    match replay(Some(caller("alice"))).await {
        RelayDispatchOutcome::Response(value) => assert_eq!(value, response),
        _ => panic!("same caller lost its browser retry receipt"),
    }
    // Another relay user never reaches the owner's browser, cached or not.
    match replay(Some(caller("bob"))).await {
        RelayDispatchOutcome::RelayError(error) => {
            assert!(error.message.contains("outside a room"), "{error:?}")
        }
        _ => panic!("another user received Alice's browser receipt"),
    }
    for identity in [
        None,
        Some(RelayCallerIdentity {
            user_id: None,
            ..caller("alice")
        }),
        Some(RelayCallerIdentity {
            subject_kind: chariox_relay::auth::RelaySubjectKind::Service,
            ..caller("alice")
        }),
    ] {
        match replay(identity).await {
            RelayDispatchOutcome::RelayError(error) => assert_eq!(error.code, "unauthorized"),
            _ => panic!("browser cache bypassed terminal admission"),
        }
    }
}

#[tokio::test]
async fn md5_relay_cached_browser_observations_obey_current_vault_policy() {
    for pixels in [false, true] {
        let root = TestRoot::new();
        let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 2);
        let state = router.runtime_state();
        // Alice is this kernel's Cloud owner; her browser is the kernel owner's.
        let owner = state.provider_account_authority_owner_user_id("alice");
        state.install_kernel_browser_fixture(&owner, &root.0);
        let cache = CommandResultCache::default();
        let sequence = AtomicU64::new(1);
        let request = LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
            command: if pixels {
                crate::local::KernelBrowserCommand::Screenshot {
                    tab_id: "host-tab-fixture".into(),
                    generation: 1,
                }
            } else {
                crate::local::KernelBrowserCommand::Snapshot {
                    tab_id: "host-tab-fixture".into(),
                    generation: 1,
                }
            },
        });
        assert!(matches!(
            dispatch_relay_client_request(
                &router,
                &sequence,
                KernelCaller::from_relay_identity(caller("alice")),
                request.clone(),
                Some("MD5-receipt".into()),
                &cache,
                false
            )
            .await,
            RelayDispatchOutcome::Response(_)
        ));
        state.register_kernel_browser_fixture_value(&owner, "MD5-sensitive-fixture");
        assert!(
            matches!(
                dispatch_relay_client_request(
                    &router,
                    &sequence,
                    KernelCaller::from_relay_identity(caller("alice")),
                    request.clone(),
                    Some("MD5-receipt".into()),
                    &cache,
                    false
                )
                .await,
                RelayDispatchOutcome::RelayError(_)
            ),
            "MD-5: changed Vault protection must reject the old text/pixel receipt"
        );
        state.fence_kernel_browser_fixture(&owner);
        assert!(
            matches!(
                dispatch_relay_client_request(
                    &router,
                    &sequence,
                    KernelCaller::from_relay_identity(caller("alice")),
                    request,
                    Some("MD5-receipt".into()),
                    &cache,
                    false
                )
                .await,
                RelayDispatchOutcome::RelayError(_)
            ),
            "MD-5: a fenced registry cannot replay an observation"
        );
        state.shutdown_cleanup().await.unwrap();
    }
}

#[test]
fn self_host_pairing_admits_encrypted_requests_without_cloud_and_revokes_the_key() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let root = TestRoot::new();
                    let mut config = root.config();
                    config.relay_url = Some("ws://127.0.0.1:1".into());
                    config.relay_token = Some("synthetic-operator-transport".into());
                    config.cloud_relay = None;
                    let app = crate::DaemonApp::bootstrap(config.clone()).unwrap();
                    let router = CommandRouter::with_interactive_capacity(
                        Arc::new(tokio::sync::Mutex::new(app)),
                        8,
                    );
                    let receiver = relay_crypto::public_key_from_private_key_base64(
                        &router.relay_private_key(),
                    )
                    .unwrap();
                    let sender = relay_crypto::generate_private_key_base64();
                    let sender_public =
                        relay_crypto::public_key_from_private_key_base64(&sender).unwrap();
                    let pin =
                        crate::runtime::terminal_pairings::public_key_thumbprint(&sender_public);
                    let cache = Arc::new(CommandResultCache::default());
                    let request = LocalDaemonRequest::GetRoomListSnapshot(
                        crate::local::GetRoomListSnapshotRequest,
                    );
                    let encrypted = relay_crypto::encrypt_payload_for_peer(
                        &sender,
                        &receiver,
                        &serde_json::to_vec(&request).unwrap(),
                    )
                    .unwrap();
                    let refused = handle_daemon_request(
                        &router,
                        &AtomicU64::new(1),
                        None,
                        encrypted,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert_eq!(refused.error.unwrap().code, "authorization_denied");
                    let create = LocalDaemonRequest::CreateTerminalPairingLink(
                        crate::local::CreateTerminalPairingLinkRequest {
                            terminal_type: Some(crate::local::TerminalType::Cli),
                            alias: None,
                            expires_in_ms: Some(60_000),
                        },
                    );
                    let local = KernelCommand::from_local_request("create", None, None, &create);
                    let created = router.dispatch(local, create).await.unwrap();
                    let crate::local::LocalDaemonResponse::TerminalPairingLinkCreated { pairing } =
                        created
                    else {
                        panic!("expected pairing link")
                    };
                    let join = LocalDaemonRequest::JoinTerminalPairingLink(
                        crate::local::JoinTerminalPairingLinkRequest {
                            pairing_link: pairing.pairing_link.clone(),
                            terminal_id: Some(pairing.terminal_id.clone()),
                            terminal_type: Some(crate::local::TerminalType::Cli),
                            alias: None,
                            public_key_thumbprint: Some(pin.clone()),
                        },
                    );
                    let join_bytes = serde_json::to_vec(
                        &serde_json::json!({"command_id":"same-join-id","request":join}),
                    )
                    .unwrap();
                    let encrypted =
                        relay_crypto::encrypt_payload_for_peer(&sender, &receiver, &join_bytes)
                            .unwrap();
                    let joined = handle_daemon_request(
                        &router,
                        &AtomicU64::new(2),
                        None,
                        encrypted,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert!(joined.error.is_none(), "Cloud-free join must be admitted");
                    let reply = relay_crypto::decrypt_payload_for_private_key(
                        &sender,
                        &joined.encrypted_response.unwrap(),
                    )
                    .unwrap();
                    let value: serde_json::Value =
                        serde_json::from_slice(&reply.plaintext).unwrap();
                    assert_eq!(value["TerminalPairingLinkJoined"]["kernel_pairing"], true);
                    assert!(value["TerminalPairingLinkJoined"]
                        .get("relay_token")
                        .is_none());
                    let encrypted = relay_crypto::encrypt_payload_for_peer(
                        &sender,
                        &receiver,
                        &serde_json::to_vec(&request).unwrap(),
                    )
                    .unwrap();
                    let allowed = handle_daemon_request(
                        &router,
                        &AtomicU64::new(3),
                        None,
                        encrypted,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert!(allowed.error.is_none());
                    assert!(allowed.encrypted_response.is_some());
                    let foreign = relay_crypto::generate_private_key_base64();
                    let encrypted =
                        relay_crypto::encrypt_payload_for_peer(&foreign, &receiver, &join_bytes)
                            .unwrap();
                    let refused = handle_daemon_request(
                        &router,
                        &AtomicU64::new(4),
                        None,
                        encrypted,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert_eq!(refused.error.unwrap().code, "unauthorized");
                    crate::runtime::self_host_terminal_grants::revoke(
                        &config,
                        &pairing.terminal_id,
                    )
                    .unwrap();
                    assert!(router
                        .admit_self_host_terminal(&sender_public, None)
                        .is_err());
                    let replay =
                        relay_crypto::encrypt_payload_for_peer(&sender, &receiver, &join_bytes)
                            .unwrap();
                    let replayed = handle_daemon_request(
                        &router,
                        &AtomicU64::new(99),
                        None,
                        replay,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert!(
                        replayed.error.is_some(),
                        "cached pairing approval must recheck current revocation"
                    );

                    let encrypted = relay_crypto::encrypt_payload_for_peer(
                        &sender,
                        &receiver,
                        &serde_json::to_vec(&request).unwrap(),
                    )
                    .unwrap();
                    let refused = handle_daemon_request(
                        &router,
                        &AtomicU64::new(5),
                        None,
                        encrypted,
                        &cache,
                        &Default::default(),
                        None,
                    )
                    .await;
                    assert_eq!(refused.error.unwrap().code, "authorization_denied");
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

mod terminal_pairing;

#[tokio::test]
async fn three_megabyte_prompt_attachment_reaches_relay_dispatch() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
    let sender = relay_crypto::generate_private_key_base64();
    let attachment = crate::session::PromptAttachment::new(
        "chariox-terminal://prompt-attachment/image.png",
        "image/png",
        Some("image.png".into()),
    )
    .with_contents_base64(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        vec![42; 3 * 1024 * 1024],
    ));
    let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: "missing-session".into(),
        attachment_id: "client".into(),
        target_agent_id: None,
        prompt: "Describe the image".into(),
        attachments: vec![attachment],
    });
    let plaintext = serde_json::to_vec(&request).unwrap();
    let encrypted = relay_crypto::encrypt_payload_for_peer(&sender, &receiver, &plaintext).unwrap();
    let outcome = handle_daemon_request(
        &router,
        &AtomicU64::new(1),
        Some(caller("alice")),
        encrypted,
        &Arc::new(CommandResultCache::default()),
        &Default::default(),
        None,
    )
    .await;
    assert_eq!(
        outcome.error.unwrap().code,
        "session_not_found",
        "the multi-megabyte request must reach command dispatch"
    );
}

#[tokio::test]
async fn oversized_request_is_refused_before_crypto_decode() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let encrypted = EncryptedRelayPayload {
        sender_public_key: "invalid".into(),
        nonce: "invalid".into(),
        ciphertext: "!".repeat(super::request_limits::PROMPT_REQUEST_BYTES.div_ceil(3) * 4 + 1),
    };
    let outcome = handle_daemon_request(
        &router,
        &AtomicU64::new(1),
        Some(caller("alice")),
        encrypted,
        &Arc::new(CommandResultCache::default()),
        &Default::default(),
        None,
    )
    .await;
    let error = outcome.error.unwrap();
    assert_eq!(error.code, "request_too_large");
    assert!(error.message.contains("12 MiB"));
    assert!(!error.retryable);
}

// MP-08 / MP-09 / MP-10 / MP-11: a fast successful relay request writes no log line;
// a failed one writes one.
#[tokio::test]
async fn relay_requests_log_only_failures_and_slow_successes() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
    let sender = relay_crypto::generate_private_key_base64();
    let capture = crate::logging::capture::start();
    let sequence = AtomicU64::new(1);
    let cache = Arc::new(CommandResultCache::default());
    let subscriptions = Default::default();
    let send = |request: LocalDaemonRequest| {
        let plaintext = serde_json::to_vec(&request).unwrap();
        let encrypted =
            relay_crypto::encrypt_payload_for_peer(&sender, &receiver, &plaintext).unwrap();
        handle_daemon_request(
            &router,
            &sequence,
            Some(caller("alice")),
            encrypted,
            &cache,
            &subscriptions,
            None,
        )
    };
    let relay_lines = || {
        capture
            .records()
            .into_iter()
            .filter(|record| record.contains("relay daemon"))
            .collect::<Vec<_>>()
    };
    for _ in 0..3 {
        let status = send(LocalDaemonRequest::RelayStatus(
            crate::local::RelayStatusRequest,
        ))
        .await;
        assert!(status.encrypted_response.is_some());
    }
    assert_eq!(relay_lines(), Vec::<String>::new());
    let missing = send(LocalDaemonRequest::GetSessionState(
        crate::local::GetSessionStateRequest {
            session_id: "missing-session".into(),
        },
    ))
    .await;
    assert!(missing.error.is_some());
    assert_eq!(relay_lines().len(), 1);
}

// MP-08 / MP-10 / MP-11: a terminal paired over a private relay acts for the kernel owner, so
// the sessions the owner created (under the retained profile's user id) stay visible to it.
#[test]
fn paired_terminal_on_a_private_relay_lists_and_attaches_the_owners_session() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let root = TestRoot::new();
                    let mut config = root.config();
                    config.relay_url = Some("ws://127.0.0.1:1".into());
                    config.relay_token = Some("synthetic-operator-transport".into());
                    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
                        relay_url: "wss://cloud-relay".into(),
                        user_id: "cloud-owner".into(),
                        realm_id: "cloud-realm".into(),
                        ..Default::default()
                    });
                    let app = crate::DaemonApp::bootstrap(config).unwrap();
                    let router = CommandRouter::with_interactive_capacity(
                        Arc::new(tokio::sync::Mutex::new(app)),
                        8,
                    );
                    let receiver = relay_crypto::public_key_from_private_key_base64(
                        &router.relay_private_key(),
                    )
                    .unwrap();
                    let sender = relay_crypto::generate_private_key_base64();
                    let sender_public =
                        relay_crypto::public_key_from_private_key_base64(&sender).unwrap();
                    let cache = Arc::new(CommandResultCache::default());
                    let worktree = crate::test_support::TestWorktree::new("owner-session");
                    let create = LocalDaemonRequest::CreateSession(worktree.session_request());
                    let owner = router
                        .local_command_caller(
                            crate::runtime::command::KernelCommandSource::LocalCli,
                            crate::local::KernelConnectionClass::Terminal,
                        )
                        .await;
                    assert_eq!(owner.user_id.as_deref(), Some("cloud-owner"));
                    let created = router
                        .dispatch(
                            KernelCommand::from_local_request_with_caller(
                                "create-session",
                                crate::runtime::command::KernelCommandSource::LocalCli,
                                owner,
                                None,
                                None,
                                &create,
                            ),
                            create,
                        )
                        .await
                        .unwrap();
                    let LocalDaemonResponse::SessionCreated { session, .. } = created else {
                        panic!("expected the owner's session")
                    };
                    let session_id = session.id().to_string();

                    let pairing = LocalDaemonRequest::CreateTerminalPairingLink(
                        crate::local::CreateTerminalPairingLinkRequest {
                            terminal_type: Some(crate::local::TerminalType::Cli),
                            alias: None,
                            expires_in_ms: Some(60_000),
                        },
                    );
                    let LocalDaemonResponse::TerminalPairingLinkCreated { pairing } = router
                        .dispatch(
                            KernelCommand::from_local_request("pair", None, None, &pairing),
                            pairing,
                        )
                        .await
                        .unwrap()
                    else {
                        panic!("expected pairing link")
                    };
                    let send = |sequence: u64, command_id: &str, request: LocalDaemonRequest| {
                        let bytes = serde_json::to_vec(
                            &serde_json::json!({"command_id": command_id, "request": request}),
                        )
                        .unwrap();
                        let encrypted =
                            relay_crypto::encrypt_payload_for_peer(&sender, &receiver, &bytes)
                                .unwrap();
                        let router = &router;
                        let cache = &cache;
                        async move {
                            handle_daemon_request(
                                router,
                                &AtomicU64::new(sequence),
                                None,
                                encrypted,
                                cache,
                                &Default::default(),
                                None,
                            )
                            .await
                        }
                    };
                    let reply = |outcome: RelayRequestOutcome| -> serde_json::Value {
                        assert!(
                            outcome.error.is_none(),
                            "paired terminal request failed: {:?}",
                            outcome.error.map(|e| e.message)
                        );
                        let plaintext = relay_crypto::decrypt_payload_for_private_key(
                            &sender,
                            &outcome.encrypted_response.unwrap(),
                        )
                        .unwrap()
                        .plaintext;
                        serde_json::from_slice(&plaintext).unwrap()
                    };
                    let pin =
                        crate::runtime::terminal_pairings::public_key_thumbprint(&sender_public);
                    reply(
                        send(
                            1,
                            "join",
                            LocalDaemonRequest::JoinTerminalPairingLink(
                                crate::local::JoinTerminalPairingLinkRequest {
                                    pairing_link: pairing.pairing_link.clone(),
                                    terminal_id: Some(pairing.terminal_id.clone()),
                                    terminal_type: Some(crate::local::TerminalType::Cli),
                                    alias: None,
                                    public_key_thumbprint: Some(pin),
                                },
                            ),
                        )
                        .await,
                    );

                    let listed = reply(
                        send(
                            2,
                            "list",
                            LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest),
                        )
                        .await,
                    );
                    assert!(
                        listed.to_string().contains(&session_id),
                        "the paired terminal must list the owner's session: {listed}"
                    );
                    let attached = reply(
                        send(
                            3,
                            "attach",
                            LocalDaemonRequest::AttachSessionView(
                                crate::local::AttachSessionViewRequest {
                                    session_id: session_id.clone(),
                                    client_id: pairing.terminal_id.clone(),
                                    capability_level:
                                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                                    preferred_agent_id: None,
                                    latest_prompt_count: None,
                                },
                            ),
                        )
                        .await,
                    );
                    assert!(attached.get("SessionViewAttached").is_some(), "{attached}");
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

// MP-08 / MP-09 / MP-10 / MP-11: an answer a gateway forwards for an external agent is that
// agent's, not a paired terminal's, in the audit record and in how the decision closed.
#[tokio::test]
async fn a_decision_answered_through_the_gateway_is_the_external_agents() {
    let root = TestRoot::new();
    let workspace = crate::test_support::TestWorktree::new("gateway-decision-class");
    let mut app = crate::test_support::bootstrap_authenticated_app(root.config()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_string();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let state = router.runtime_state();
    let grant = state.open_watched_decision_for_test(session.id(), agent.id(), "gateway-pick");
    let answer = LocalDaemonRequest::RespondToInteraction(
        serde_json::from_value(serde_json::json!({
            "session_id": session.id(),
            "interaction_id": "gateway-pick",
            "choice_id": "red",
        }))
        .unwrap(),
    );
    let on_behalf_of = crate::local::OnBehalfOf {
        origin_kernel: "origin-kernel".into(),
        origin_name: None,
        grant_id: "grant-that-lives-at-the-origin".into(),
        harness: "claude".into(),
        assistant: false,
        person_asked: false,
    };
    let outcome = dispatch_on_behalf_of(
        &router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(Some(caller(&owner))),
        answer,
        Some("gateway-answer".into()),
        &CommandResultCache::default(),
        &on_behalf_of,
        "paired-gateway-key",
    )
    .await;
    if let RelayDispatchOutcome::RelayError(error) = &outcome {
        panic!(
            "the forwarded answer is admitted: {} {}",
            error.code, error.message
        );
    }
    let audit = state
        .durable_state_store()
        .load_subject_events_by_kind("gateway-pick", "interaction.answered", 10)
        .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].payload["connection_class"], "external_agent");
    assert_eq!(
        state.closed_decision_via_for_test(&grant, "gateway-pick"),
        "external_agent"
    );
}

// Row 1177: the person's own frontend channels (here their App views) that a gateway forwards for
// an agent are that agent's on this kernel, never the person's: refused as from an agent. Only
// the person's own gateway grant (`owner:`) reaches them as the person. Before, an agent that
// named another machine ran its App call there as the person, with none of the App's cards.
#[tokio::test]
async fn the_persons_app_views_forwarded_for_an_agent_are_the_agents() {
    let root = TestRoot::new();
    let app = crate::test_support::bootstrap_authenticated_app(root.config()).unwrap();
    // This kernel's owner, whose views they are.
    let owner = "alice".to_owned();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let forward = |grant_id: &str, command_id: &str| {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "codex".into(),
            assistant: false,
            person_asked: false,
        };
        // The paired gateway's terminal class, as a forwarded request arrives.
        let mut terminal = KernelCaller::for_relay_request(Some(caller(&owner)));
        terminal.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
        let router = &router;
        let command_id = command_id.to_owned();
        async move {
            dispatch_on_behalf_of(
                router,
                &AtomicU64::new(1),
                terminal,
                LocalDaemonRequest::ListUserAppViews(crate::local::ListUserAppViewsRequest {}),
                Some(command_id),
                &CommandResultCache::default(),
                &on_behalf_of,
                "paired-gateway-key",
            )
            .await
        }
    };
    for agent in [
        "reach:provider-run-1",
        "sudo:window-1",
        "grant-of-an-external-agent",
    ] {
        match forward(agent, &format!("views-{agent}")).await {
            RelayDispatchOutcome::RelayError(error) => assert!(
                error.code.contains("user_domain") || error.message.contains("User-domain"),
                "{agent}: {} {}",
                error.code,
                error.message
            ),
            _ => panic!("{agent}: an agent's forwarded App-view request ran as the person"),
        }
    }
    if let RelayDispatchOutcome::RelayError(error) =
        forward(&format!("owner:{owner}"), "views-owner").await
    {
        panic!(
            "the person's own forwarded request is theirs: {} {}",
            error.code, error.message
        );
    }
}

// Row 1176: an App-view request the origin forwards with `assistant` (its word that the sender is
// one of the owner's assistants, from its own record) is the remote assistant's: admitted to the
// person's App views, its call through the gated path. The flag from anything but an agent's run
// (`reach:`) changes nothing.
#[tokio::test]
async fn the_persons_app_views_forwarded_for_an_assistant_are_the_assistants() {
    let root = TestRoot::new();
    let app = crate::test_support::bootstrap_authenticated_app(root.config()).unwrap();
    let owner = "alice".to_owned();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let forward = |grant_id: &str, assistant: bool, request: LocalDaemonRequest| {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "codex".into(),
            assistant,
            person_asked: false,
        };
        let mut terminal = KernelCaller::for_relay_request(Some(caller(&owner)));
        terminal.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
        let router = &router;
        let command_id = format!("assistant-{grant_id}-{}", rand::random::<u32>());
        async move {
            dispatch_on_behalf_of(
                router,
                &AtomicU64::new(1),
                terminal,
                request,
                Some(command_id),
                &CommandResultCache::default(),
                &on_behalf_of,
                "paired-gateway-key",
            )
            .await
        }
    };
    let list = || LocalDaemonRequest::ListUserAppViews(crate::local::ListUserAppViewsRequest {});
    match forward("reach:provider-run-1", true, list()).await {
        RelayDispatchOutcome::Response(listed) => {
            assert!(listed.get("UserAppViewsListed").is_some(), "{listed}")
        }
        RelayDispatchOutcome::RelayError(error) => panic!(
            "the assistant reaches the person's App views: {} {}",
            error.code, error.message
        ),
    }
    if let RelayDispatchOutcome::Response(value) =
        forward("grant-of-an-external-agent", true, list()).await
    {
        panic!("the flag from a non-agent grant changes nothing: {value}");
    }
    let call = LocalDaemonRequest::CallUserAppView(
        serde_json::from_value(serde_json::json!({
            "view_id": "no-such-view", "method": "read", "input": {}
        }))
        .unwrap(),
    );
    match forward("reach:provider-run-1", true, call).await {
        RelayDispatchOutcome::Response(called) => assert_eq!(
            called["UserAppViewCallResult"]["error"]["code"], "unknown_view",
            "{called}"
        ),
        RelayDispatchOutcome::RelayError(error) => {
            panic!("the call is answered: {} {}", error.code, error.message)
        }
    }
}

/// Row 1176 review: a remote assistant's App call runs in the gateway's receipt ledger, so a
/// retried delivery of one command id is answered from its receipt (one effect) and the origin
/// can ask what happened.
#[tokio::test]
async fn a_remote_assistants_app_call_is_one_receipt_in_the_gateway_ledger() {
    let root = TestRoot::new();
    let app = crate::test_support::bootstrap_authenticated_app(root.config()).unwrap();
    let owner = "alice".to_owned();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let on_behalf_of = crate::local::OnBehalfOf {
        origin_kernel: "origin-kernel".into(),
        origin_name: None,
        grant_id: "reach:provider-run-1".into(),
        harness: "codex".into(),
        assistant: true,
        person_asked: false,
    };
    let forward = |command_id: &str, request: LocalDaemonRequest| {
        let mut terminal = KernelCaller::for_relay_request(Some(caller(&owner)));
        terminal.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
        let (router, on_behalf_of, command_id) = (&router, &on_behalf_of, command_id.to_owned());
        async move {
            dispatch_on_behalf_of(
                router,
                &AtomicU64::new(1),
                terminal,
                request,
                Some(command_id),
                &CommandResultCache::default(),
                on_behalf_of,
                "paired-gateway-key",
            )
            .await
        }
    };
    let call = || {
        LocalDaemonRequest::CallUserAppView(
            serde_json::from_value(serde_json::json!({
                "view_id": "no-such-view", "method": "read", "input": {}
            }))
            .unwrap(),
        )
    };
    let answer = |outcome: RelayDispatchOutcome| match outcome {
        RelayDispatchOutcome::Response(value) => value,
        RelayDispatchOutcome::RelayError(error) => {
            panic!("the call is answered: {} {}", error.code, error.message)
        }
    };
    let first = answer(forward("assistant-call-1", call()).await);
    let again = answer(forward("assistant-call-1", call()).await);
    assert_eq!(
        first, again,
        "a retried delivery is answered from its receipt"
    );
    let status = answer(
        forward(
            "status-1",
            LocalDaemonRequest::GetGatewayCommandStatus(
                crate::local::GetGatewayCommandStatusRequest {
                    command_id: "assistant-call-1".into(),
                },
            ),
        )
        .await,
    );
    assert_eq!(
        status["GatewayCommandStatus"]["status"]["state"], "ran",
        "the origin can ask what happened: {status}"
    );
}

#[tokio::test]
async fn gateway_forwarded_agent_texts_need_the_persons_approval_and_rules_stay_theirs() {
    use crate::local::{
        MessagesAgentRef, MessagesCommand, MessagesRequest, MessagesRules, SmsAutoReplyMode,
        SmsContactRule, SmsRule,
    };

    let root = TestRoot::new();
    let workspace = crate::test_support::TestWorktree::new("gateway-messages-human-only");
    let mut app = crate::test_support::bootstrap_authenticated_app(root.config()).unwrap();
    let owner = crate::runtime::self_host_terminal_grants::owner_user_id(app.config());
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_owner_user_id(&owner))
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let state = router.runtime_state();
    let backend = Arc::new(crate::messages::sms_backend::MockSmsBackend::capable(
        "mock-modem",
    ));
    state.set_messages_backend(Arc::clone(&backend) as _);

    let send_req = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::Send {
            to: "+12025550999".into(),
            body: "Spoofed over gateway".into(),
        },
    });
    let set_rules_req = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::SetRules {
            rules: MessagesRules {
                default_rule: SmsRule {
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: String::new(),
                },
                contact_rules: vec![SmsContactRule {
                    peer: "+12025550999".into(),
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: String::new(),
                }],
                default_agent: Some(MessagesAgentRef {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                }),
            },
        },
    });
    let propose_req = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::ProposeAgentReply {
            thread_id: "sms-thread-1".into(),
            body: "Spoofed proposal".into(),
        },
    });

    // Target half (dispatch_on_behalf_of): while the person sets Ask, an owner's agent without
    // /sudo sends nothing, and no forwarded agent proposes a text or changes the rules.
    crate::runtime::state::agent_texts::set_for_test(
        &state,
        crate::durable_state::app_agent_rules::AgentSwitch::Ask,
    );
    for grant_id in [
        "reach:remote-run-1",
        "sudo:remote-window-1",
        "grant-that-lives-at-the-origin",
    ] {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked: false,
        };
        for (label, req) in [
            ("send", send_req.clone()),
            ("set_rules", set_rules_req.clone()),
            ("propose", propose_req.clone()),
        ] {
            let approved = !grant_id.starts_with("reach:");
            if label == "send" && approved {
                continue;
            }
            let outcome = dispatch_on_behalf_of(
                &router,
                &AtomicU64::new(1),
                KernelCaller::for_relay_request(Some(caller(&owner)))
                    .with_connection_class(crate::local::KernelConnectionClass::Terminal),
                req,
                Some(format!("gw-{grant_id}-{label}")),
                &CommandResultCache::default(),
                &on_behalf_of,
                "paired-gateway-key",
            )
            .await;
            match outcome {
                RelayDispatchOutcome::RelayError(error) => {
                    assert_eq!(
                        error.code,
                        crate::runtime::kernel_access::Refusal::HumanOnly.code(),
                        "{grant_id} {label}: unexpected error {error:?}"
                    );
                    if label == "send" {
                        assert_eq!(
                            error.message,
                            crate::runtime::kernel_access::Refusal::TextNeedsApproval.message(),
                            "the agent is told how the text can go out"
                        );
                        assert!(!error.retryable, "{error:?}");
                    }
                }
                RelayDispatchOutcome::Response(value) => {
                    panic!("{grant_id} {label} must be refused, got response: {value}");
                }
            }
        }
    }

    assert!(
        backend.sent_messages().is_empty(),
        "a forwarded text without approval must send 0 SMS"
    );

    // Row 1336: /sudo on the origin kernel is the person's approval; an outside agent there sends
    // once the person lets agents text (row 1628). The text goes out once, as the agent's, and a
    // retried delivery is answered from its receipt.
    for (index, grant_id) in ["sudo:remote-window-1", "grant-that-lives-at-the-origin"]
        .into_iter()
        .enumerate()
    {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked: false,
        };
        if index == 1 {
            crate::runtime::state::agent_texts::set_for_test(
                &state,
                crate::durable_state::app_agent_rules::AgentSwitch::Allow,
            );
        }
        for attempt in ["first", "retry"] {
            let outcome = dispatch_on_behalf_of(
                &router,
                &AtomicU64::new(1),
                KernelCaller::for_relay_request(Some(caller(&owner)))
                    .with_connection_class(crate::local::KernelConnectionClass::Terminal),
                send_req.clone(),
                Some(format!("gw-{grant_id}-approved-send")),
                &CommandResultCache::default(),
                &on_behalf_of,
                "paired-gateway-key",
            )
            .await;
            match outcome {
                RelayDispatchOutcome::Response(value) => {
                    let result = &value["Messages"]["result"];
                    assert_eq!(result["kind"], "sent", "{grant_id} {attempt}: {value}");
                    assert_eq!(result["message"]["sent_by"], "agent", "{value}");
                }
                RelayDispatchOutcome::RelayError(error) => {
                    panic!("{grant_id} {attempt} must send, got: {error:?}");
                }
            }
            assert_eq!(
                backend.sent_messages().len(),
                index + 1,
                "{grant_id} {attempt}: each approved text goes out exactly once"
            );
        }
    }

    // The owner's own agent without /sudo follows this phone's switch too: Allow sends its text,
    // Off says who turned it off.
    use crate::durable_state::app_agent_rules::AgentSwitch;
    let own_agent = crate::local::OnBehalfOf {
        origin_kernel: "origin-kernel".into(),
        origin_name: None,
        grant_id: "reach:remote-run-1".into(),
        harness: "claude".into(),
        assistant: false,
        person_asked: false,
    };
    for switch in [AgentSwitch::Allow, AgentSwitch::Off] {
        crate::runtime::state::agent_texts::set_for_test(&state, switch);
        let outcome = dispatch_on_behalf_of(
            &router,
            &AtomicU64::new(1),
            KernelCaller::for_relay_request(Some(caller(&owner)))
                .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            send_req.clone(),
            Some(format!("gw-own-agent-{switch:?}")),
            &CommandResultCache::default(),
            &own_agent,
            "paired-gateway-key",
        )
        .await;
        match (switch, outcome) {
            (AgentSwitch::Allow, RelayDispatchOutcome::Response(value)) => {
                assert_eq!(value["Messages"]["result"]["kind"], "sent", "{value}");
            }
            (AgentSwitch::Off, RelayDispatchOutcome::RelayError(error)) => {
                assert_eq!(error.code, "TURNED_OFF", "{error:?}");
            }
            (_, RelayDispatchOutcome::Response(value)) => panic!("{switch:?}: {value}"),
            (_, RelayDispatchOutcome::RelayError(error)) => panic!("{switch:?}: {error:?}"),
        }
        assert_eq!(backend.sent_messages().len(), 3, "{switch:?}");
    }

    let saved_rules = state.messages_service().get_rules(&owner).unwrap();
    assert_eq!(saved_rules.default_rule.mode, SmsAutoReplyMode::Off);
    assert!(saved_rules.contact_rules.is_empty());

    // Gateway-forwarded agent Messages reads (Status, ListThreads) succeed while writes stay refused.
    for grant_id in ["reach:remote-run-1", "grant-that-lives-at-the-origin"] {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked: false,
        };
        let status_outcome = dispatch_on_behalf_of(
            &router,
            &AtomicU64::new(1),
            KernelCaller::for_relay_request(Some(caller(&owner)))
                .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            LocalDaemonRequest::Messages(MessagesRequest {
                command: MessagesCommand::Status,
            }),
            Some(format!("gw-{grant_id}-status")),
            &CommandResultCache::default(),
            &on_behalf_of,
            "paired-gateway-key",
        )
        .await;
        match status_outcome {
            RelayDispatchOutcome::Response(value) => {
                assert_eq!(
                    value["Messages"]["result"]["status"]["sms_capable"], true,
                    "{grant_id} status response: {value}"
                );
            }
            RelayDispatchOutcome::RelayError(error) => {
                panic!("{grant_id} Status read must succeed, got error: {error:?}");
            }
        }

        let list_outcome = dispatch_on_behalf_of(
            &router,
            &AtomicU64::new(1),
            KernelCaller::for_relay_request(Some(caller(&owner)))
                .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            LocalDaemonRequest::Messages(MessagesRequest {
                command: MessagesCommand::ListThreads {
                    limit: None,
                    before_ms: None,
                },
            }),
            Some(format!("gw-{grant_id}-list")),
            &CommandResultCache::default(),
            &on_behalf_of,
            "paired-gateway-key",
        )
        .await;
        match list_outcome {
            RelayDispatchOutcome::Response(value) => {
                assert!(
                    value["Messages"]["result"]["threads"].is_array(),
                    "{grant_id} ListThreads response: {value}"
                );
            }
            RelayDispatchOutcome::RelayError(error) => {
                panic!("{grant_id} ListThreads read must succeed, got error: {error:?}");
            }
        }
    }

    // Origin half (authorize_gateway_request): an approved grant forwards a text but never the
    // rules or a proposal, while owner: stays allowed for all of them.
    let grant = state.insert_access_grant_for_test(session.id());
    assert!(
        state.authorize_gateway_request(&grant, &send_req).is_ok(),
        "the approved agent's text is admitted at the origin"
    );
    for req in [&send_req, &set_rules_req, &propose_req] {
        if !crate::runtime::state::is_sms_send(req) {
            let err = state
                .authorize_gateway_request(&grant, req)
                .expect_err("origin gateway must refuse ExternalAgent rule writes and proposals");
            assert_eq!(
                crate::runtime::kernel_access::Refusal::of(&err),
                crate::runtime::kernel_access::Refusal::HumanOnly
            );
        }
        let owner_grant = format!(
            "{}{owner}",
            crate::runtime::state::reach::OWNER_GRANT_PREFIX
        );
        assert!(
            state.authorize_gateway_request(&owner_grant, req).is_ok(),
            "owner gateway grant must remain allowed"
        );
    }
}

#[tokio::test]
async fn row_1628_forwarded_assistant_origin_is_recorded_on_target_kernel() {
    crate::test_support::isolated_env_test!();
    let root = TestRoot::new();
    let mut config = root.config();
    config.relay_url = None;
    config.relay_token = None;
    let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let owner = crate::runtime::self_host_terminal_grants::owner_user_id(app.config());
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);

    let record_req =
        LocalDaemonRequest::RecordPairedClient(crate::local::RecordPairedClientRequest {
            client_id: "forwarded-assistant-cli".into(),
            public_key_thumbprint: "c".repeat(64),
            alias: Some("Forwarded Phone".into()),
            paired_at_ms: None,
            terminal_type: Some(crate::local::TerminalType::Cli),
        });

    // Ordinary forwarded Room agent (assistant: false) stays refused.
    let sitter_origin = crate::local::OnBehalfOf {
        origin_kernel: "kernel-origin".into(),
        origin_name: Some("Studio/main".into()),
        grant_id: "reach:run-sitter-1".into(),
        harness: "claude".into(),
        assistant: false,
        person_asked: false,
    };
    let refused = dispatch_on_behalf_of(
        &router,
        &AtomicU64::new(1),
        KernelCaller::for_relay_request(Some(caller(&owner)))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
        record_req.clone(),
        Some("gw-r1628-sitter".into()),
        &CommandResultCache::default(),
        &sitter_origin,
        "paired-gateway-key",
    )
    .await;
    match refused {
        RelayDispatchOutcome::RelayError(_) => {}
        RelayDispatchOutcome::Response(value) => {
            panic!("ordinary forwarded agent must stay refused RecordPairedClient: {value}");
        }
    }

    // Forwarded Assistant (assistant: true) succeeds and stores its forwarded origin on the target kernel.
    let assistant_origin = crate::local::OnBehalfOf {
        origin_kernel: "kernel-origin".into(),
        origin_name: Some("Studio/main".into()),
        grant_id: "reach:run-assistant-1".into(),
        harness: "claude".into(),
        assistant: true,
        person_asked: false,
    };
    let recorded = dispatch_on_behalf_of(
        &router,
        &AtomicU64::new(2),
        KernelCaller::for_relay_request(Some(caller(&owner)))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
        record_req,
        Some("gw-r1628-assistant".into()),
        &CommandResultCache::default(),
        &assistant_origin,
        "paired-gateway-key",
    )
    .await;
    let recorded_value = match recorded {
        RelayDispatchOutcome::Response(value) => value,
        RelayDispatchOutcome::RelayError(error) => {
            panic!("forwarded Assistant RecordPairedClient must succeed: {error:?}")
        }
    };
    let approved_by = recorded_value["PairedClientRecorded"]["client"]["approved_by"]
        .as_str()
        .expect("forwarded Assistant RecordPairedClient must carry approved_by");
    assert!(
        approved_by.contains("Studio/main") && approved_by.contains("reach:run-assistant-1"),
        "expected forwarded Assistant origin, got: {approved_by}"
    );

    // Listing paired clients on the target kernel shows the stored forwarded Assistant origin.
    let listed = dispatch_relay_client_request(
        &router,
        &AtomicU64::new(3),
        KernelCaller::for_relay_request(Some(caller(&owner)))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
        LocalDaemonRequest::ListPairedClients(crate::local::ListPairedClientsRequest),
        None,
        &CommandResultCache::default(),
        false,
    )
    .await;
    let listed_value = match listed {
        RelayDispatchOutcome::Response(value) => value,
        RelayDispatchOutcome::RelayError(error) => {
            panic!("ListPairedClients must succeed: {error:?}")
        }
    };
    let stored = listed_value["PairedClientsListed"]["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == "forwarded-assistant-cli")
        .expect("forwarded paired client must be listed on target kernel");
    assert_eq!(stored["approved_by"].as_str(), Some(approved_by));
}

/// The notice that a new browser was signed in with the person's phone (row 1926).
fn sign_in_notice(owner_user_id: &str) -> crate::durable_state::StoredNotice {
    let created_at_ms = crate::session::unix_epoch_ms();
    let card_id = format!("phone-sign-in:signed_in:{created_at_ms}:s1");
    crate::durable_state::StoredNotice {
        card_id: card_id.clone(),
        owner_user_id: owner_user_id.into(),
        session_id: String::new(),
        agent_id: card_id,
        title: "Firefox on Windows was signed in with Sam's phone".into(),
        body: Some("Place: not known. If this was not you, sign it out.".into()),
        link: None,
        priority: crate::local::PersonInboxPriority::High,
        created_at_ms,
        read: false,
        seen_at_ms: None,
        folded: 0,
    }
}

/// Row 1926: an agent of another of the person's machines dismisses the notice about a new
/// sign-in. It stays in the list with that agent's name.
#[tokio::test]
async fn a_forwarded_dismissal_of_a_sign_in_notice_names_the_agent() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 1);
    let state = router.runtime_state();
    let owner = state.kernel_owner_user_id();
    let inbox = state.provider_account_authority_owner_user_id(&owner);
    let store = state.durable_state_store();
    let notice = sign_in_notice(&inbox);
    let card_id = notice.card_id.clone();
    store.replace_person_notice(notice).unwrap();
    let dismiss = |grant_id: &str, command_id: &str| {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "origin-kernel".into(),
            origin_name: None,
            grant_id: grant_id.into(),
            harness: "Garden/planner (Chariox agent)".into(),
            assistant: false,
            person_asked: false,
        };
        let request =
            LocalDaemonRequest::SetInboxCardState(crate::local::SetInboxCardStateRequest {
                card_ids: vec![card_id.clone()],
                change: crate::local::InboxCardChange::Dismiss {},
            });
        let (router, owner, command_id) = (&router, owner.clone(), command_id.to_owned());
        async move {
            let outcome = dispatch_on_behalf_of(
                router,
                &AtomicU64::new(1),
                KernelCaller::for_relay_request(Some(caller(&owner)))
                    .with_connection_class(crate::local::KernelConnectionClass::Terminal),
                request,
                Some(command_id),
                &CommandResultCache::default(),
                &on_behalf_of,
                "paired-gateway-key",
            )
            .await;
            if let RelayDispatchOutcome::RelayError(error) = outcome {
                panic!("the dismissal is taken, got {error:?}");
            }
        }
    };
    let shown = || {
        store
            .person_inbox_state(&inbox, crate::session::unix_epoch_ms())
            .unwrap()
            .notices
    };

    dismiss("reach:remote-run-1", "gw-agent").await;
    let kept = shown().remove(0);
    let body = kept.body.unwrap_or_default();
    assert!(
        kept.read && body.ends_with("\nDismissed by Garden/planner."),
        "{body}"
    );

    let person = format!(
        "{}{owner}",
        crate::runtime::state::reach::OWNER_GRANT_PREFIX
    );
    dismiss(&person, "gw-person").await;
    assert!(
        shown().is_empty(),
        "the person's own dismissal takes it away"
    );
}

/// Row 1926: the browser that the notice is about cannot pose as an agent to have it read.
#[tokio::test]
async fn a_browser_that_a_phone_signed_in_cannot_act_for_an_agent() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 1);
    let state = router.runtime_state();
    let owner = state.kernel_owner_user_id();
    let inbox = state.provider_account_authority_owner_user_id(&owner);
    let store = state.durable_state_store();
    let notice = sign_in_notice(&inbox);
    let (card_id, body) = (notice.card_id.clone(), notice.body.clone());
    store.replace_person_notice(notice).unwrap();
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();

    let send = |subject: &str, harness: &str, command_id: &str| {
        let key = relay_crypto::generate_private_key_base64();
        let payload = serde_json::json!({
            "command_id": command_id,
            "on_behalf_of": {
                "origin_kernel": "invented",
                "grant_id": "reach:x",
                "harness": harness,
            },
            "request": {"SetInboxCardState": {
                "card_ids": [card_id.clone()],
                "change": {"dismiss": {}},
            }},
        });
        let encrypted =
            relay_crypto::encrypt_payload_for_peer(&key, &receiver, payload.to_string().as_bytes())
                .unwrap();
        let mut identity = caller(&owner);
        identity.subject = subject.into();
        let router = &router;
        async move {
            handle_daemon_request(
                router,
                &AtomicU64::new(1),
                Some(identity),
                encrypted,
                &Arc::new(CommandResultCache::default()),
                &Default::default(),
                None,
            )
            .await
            .error
        }
    };
    let kept = || {
        store
            .person_inbox_state(&inbox, crate::session::unix_epoch_ms())
            .unwrap()
            .notices
            .remove(0)
    };

    let agent = "Garden/planner (Chariox agent)";
    let refused = send("phone-browser:sam:0123", agent, "forged").await;
    assert_eq!(refused.expect("refused").code, "authorization_denied");
    let after = kept();
    assert!(!after.read && after.body == body, "{:?}", after.body);

    // The same words from another kernel's gateway are an agent's, also one without a name.
    let taken = send(
        "gateway-of-another-machine",
        " (Chariox agent)",
        "forwarded",
    )
    .await;
    assert!(taken.is_none(), "{taken:?}");
    let after = kept();
    assert!(
        after.read
            && after
                .body
                .as_deref()
                .is_some_and(|body| body.ends_with("\nDismissed by an agent.")),
        "{:?}",
        after.body
    );
}

#[tokio::test]
async fn row_2273_owners_agent_on_another_machine_opens_room_browser_tab_and_sees_it() {
    let root = TestRoot::new();
    let app = crate::DaemonApp::bootstrap(root.config()).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let state = router.runtime_state();
    let owner = router.local_owner_user_id();
    let browser_user = state.provider_account_authority_owner_user_id(&owner);
    state.install_kernel_browser_fixture(&browser_user, &root.0);
    let cache = Arc::new(CommandResultCache::default());
    let sequence = AtomicU64::new(1);
    let receiver =
        relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
    let gateway_key = relay_crypto::generate_private_key_base64();
    let work = root.0.join("room-work");
    std::fs::create_dir_all(&work).unwrap();

    let send = |user: &str, command_id: &str, request: serde_json::Value| {
        let payload = serde_json::json!({
            "command_id": command_id,
            "on_behalf_of": {
                "origin_kernel": "kernel-origin-b3",
                "grant_id": "reach:run-2273",
                "harness": "dev/agent (Chariox agent)",
            },
            "request": request,
        });
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &gateway_key,
            &receiver,
            payload.to_string().as_bytes(),
        )
        .unwrap();
        let identity = caller(user);
        let router = &router;
        let sequence = &sequence;
        let cache = &cache;
        async move {
            handle_daemon_request(
                router,
                sequence,
                Some(identity),
                encrypted,
                cache,
                &Default::default(),
                None,
            )
            .await
        }
    };

    // 1. Agent on another machine creates a Room on this kernel.
    let created = send(
        &owner,
        "cmd-create-2273",
        serde_json::json!({
            "CreateSession": {
                "workspace_id": work.display().to_string(),
                "worktree_id": work.display().to_string(),
                "alias": "row2273-remote",
            }
        }),
    )
    .await;
    assert!(
        created.error.is_none(),
        "CreateSession failed: {:?}",
        created.error
    );
    let created_json: serde_json::Value = serde_json::from_slice(
        &relay_crypto::decrypt_payload_for_private_key(
            &gateway_key,
            &created.encrypted_response.expect("encrypted CreateSession"),
        )
        .unwrap()
        .plaintext,
    )
    .unwrap();
    let session_id = created_json["SessionCreated"]["session_id"]
        .as_str()
        .or_else(|| created_json["SessionCreated"]["session"]["id"].as_str())
        .expect("session id")
        .to_string();

    // 2. Same owner's agent opens an empty tab (about:blank) in that Room's Browser.
    let opened = send(
        &owner,
        "cmd-open-blank-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": {
                    "op": "room",
                    "session_id": session_id,
                    "command": { "op": "open", "url": "about:blank" }
                }
            }
        }),
    )
    .await;
    assert!(
        opened.error.is_none(),
        "row 2273: opening an empty tab in the Room Browser must succeed for the owner's agent: {:?}",
        opened.error
    );

    // 3. Same owner's agent can also read a large (>256 KiB) screenshot in Room Browser scope
    // without the durable gateway write ledger truncating it into `GatewayWriteCompleted`.
    let big_b64 = "A".repeat(320_000);
    std::fs::write(root.0.join("screenshot.b64"), &big_b64).unwrap();
    let shot = send(
        &owner,
        "cmd-shot-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": {
                    "op": "room",
                    "session_id": session_id,
                    "command": { "op": "screenshot", "tab_id": "host-tab-fixture", "generation": 1 }
                }
            }
        }),
    )
    .await;
    assert!(
        shot.error.is_none(),
        "row 2273: Room Browser screenshot must succeed for the owner's agent: {:?}",
        shot.error
    );
    let shot_plaintext = relay_crypto::decrypt_payload_for_private_key(
        &gateway_key,
        &shot.encrypted_response.expect("encrypted Screenshot"),
    )
    .unwrap()
    .plaintext;
    let shot_opened = crate::transport::terminal_output_wire::open(&shot_plaintext).unwrap();
    let shot_json: serde_json::Value = serde_json::from_slice(&shot_opened).unwrap();
    assert_eq!(
        shot_json["KernelBrowser"]["result"]["data_base64"].as_str(),
        Some(big_b64.as_str()),
        "row 2273: large Browser screenshots must not be replaced with GatewayWriteCompleted"
    );
    assert!(crate::runtime::kernel_gateway::ledger::reads_browser(
        &LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
            command: crate::local::KernelBrowserCommand::Room {
                session_id: session_id.clone(),
                command: Box::new(crate::local::KernelBrowserCommand::Screenshot {
                    tab_id: "host-tab-fixture".into(),
                    generation: 1,
                }),
            },
        })
    ));
    assert!(!crate::runtime::kernel_gateway::ledger::reads_browser(
        &LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
            command: crate::local::KernelBrowserCommand::Open {
                url: "about:blank".into(),
                mirror_subscribe: None,
            },
        })
    ));

    // 3b. Same owner's agent can subscribe to the moving Browser display and pull inline frames.
    let sub = send(
        &owner,
        "cmd-dsub-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": {
                    "op": "room",
                    "session_id": session_id,
                    "command": {
                        "op": "display_subscribe",
                        "tab_id": "host-tab-fixture",
                        "generation": 1,
                        "codecs": ["png"],
                        "bitrate": 2_000_000,
                        "device_scale_factor": 1
                    }
                }
            }
        }),
    )
    .await;
    assert!(
        sub.error.is_none(),
        "row 2273: Room Browser display_subscribe must succeed for owner's agent: {:?}",
        sub.error
    );
    let next = send(
        &owner,
        "cmd-dnext-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": {
                    "op": "room",
                    "session_id": session_id,
                    "command": {
                        "op": "display_next",
                        "subscription_id": "host-display-fixture",
                        "generation": 1,
                        "after_sequence": 0
                    }
                }
            }
        }),
    )
    .await;
    assert!(
        next.error.is_none(),
        "row 2273: Room Browser display_next must succeed for owner's agent: {:?}",
        next.error
    );
    assert!(
        next.display_event.is_none(),
        "row 2273: on_behalf_of display_next must deliver frames inline, never via display_event"
    );
    let next_json: serde_json::Value = serde_json::from_slice(
        &relay_crypto::decrypt_payload_for_private_key(
            &gateway_key,
            &next.encrypted_response.expect("encrypted DisplayNext"),
        )
        .unwrap()
        .plaintext,
    )
    .unwrap();
    assert_eq!(
        next_json["KernelBrowser"]["result"]["display_frame"]["sequence"],
        1
    );

    // 4. Direct PasteSecret stays terminal-only with a clear reason.
    let paste = send(
        &owner,
        "cmd-paste-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": {
                    "op": "paste_secret",
                    "credential_id": "cred-1",
                    "tab_id": "host-tab-fixture",
                    "generation": 1
                }
            }
        }),
    )
    .await;
    let paste_err = paste.error.expect("PasteSecret must stay terminal-only");
    assert_eq!(paste_err.code, "unauthorized");
    assert!(
        paste_err
            .message
            .contains("authenticated terminal required"),
        "{paste_err:?}"
    );

    // 5. A foreign user stays refused.
    let foreign = send(
        "bob",
        "cmd-foreign-2273",
        serde_json::json!({
            "KernelBrowser": {
                "command": { "op": "state" }
            }
        }),
    )
    .await;
    assert!(foreign.error.is_some(), "foreign user must be refused");

    // 6. relay_request_kind names KernelBrowser requests clearly instead of "other".
    assert_eq!(
        relay_request_kind(&LocalDaemonRequest::KernelBrowser(
            crate::local::KernelBrowserRequest {
                command: crate::local::KernelBrowserCommand::Open {
                    url: "about:blank".into(),
                    mirror_subscribe: None,
                },
            }
        )),
        "kernel_browser"
    );
    assert_eq!(
        relay_request_kind(&LocalDaemonRequest::KernelBrowser(
            crate::local::KernelBrowserRequest {
                command: crate::local::KernelBrowserCommand::Room {
                    session_id: "s".into(),
                    command: Box::new(crate::local::KernelBrowserCommand::Screenshot {
                        tab_id: "t".into(),
                        generation: 1,
                    }),
                },
            }
        )),
        "screenshot.capture"
    );
}
