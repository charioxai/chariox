// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::durable_state::{
    app_publishers::AppPublisherMutation, app_state::fixture_event_package,
};
use crate::local::*;
use crate::runtime::command::KernelCommand;
use crate::{
    app::DaemonApp,
    config::DaemonConfig,
    session::{CollaborationLevel, RuntimeSession},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chariox_app_runtime::publisher_trust::TrustDecision;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;

struct Fixture {
    state: KernelRuntimeState,
    session: String,
    path: std::path::PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "chariox-install-control-{:016x}",
                rand::random::<u64>()
            ));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut config = DaemonConfig::for_tests().with_session_history_root(path.join("history"));
        config.user_config.credential_vault.path = path.join("vault.json").display().to_string();
        crate::secret::unlock_chariox_encrypted_vault(
            path.join("vault.json"),
            "dev-install-test",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        config.user_config.state.path = Some(path.join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(path.join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(path.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(path.join("artifact-index.sqlite").display().to_string());
        let app = DaemonApp::bootstrap(config).unwrap();
        let mut session = RuntimeSession::new(
            "install-session",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.add_member("alice", None, CollaborationLevel::Full);
        let session_id = session.id().to_owned();
        app.sessions_mut().restore_session(session);
        let config = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        let state = KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        );
        Self {
            state,
            session: session_id,
            path,
        }
    }
    fn control(&self) -> &AppInstallControl {
        self.state.app_control().installs()
    }
    async fn request(&self, owner: &str, request: LocalDaemonRequest) -> LocalDaemonResponse {
        let mut command = KernelCommand::from_local_request("install-test", None, None, &request);
        command.caller.user_id = Some(owner.into());
        if let Some(response) = self
            .state
            .app_control()
            .dev_push()
            .execute(&self.state, &command, &request)
            .await
        {
            return response;
        }
        self.control()
            .execute(&self.state, &command, &request)
            .await
            .unwrap()
    }
    async fn uploaded(&self) -> (String, String) {
        let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
        self.control()
            .0
            .shared
            .store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Enroll {
                    publisher,
                    expected_revision: 0,
                    decision: TrustDecision {
                        decision_id: "enroll".into(),
                        authority_ref: "kernel_test".into(),
                    },
                    now_ms: 1,
                },
            )
            .unwrap();
        self.upload_bytes("upload", &bytes).await
    }
    async fn upload_bytes(&self, request: &str, bytes: &[u8]) -> (String, String) {
        let digest = format!("sha256:{:x}", Sha256::digest(bytes));
        let begin = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
            request_id: request.into(),
            expected_size: bytes.len() as u64,
            sha256: digest.clone(),
        });
        let mut command = KernelCommand::from_local_request("upload", None, None, &begin);
        command.caller.user_id = Some("alice".into());
        let LocalDaemonResponse::AppPackageUploadStatus { upload } = self
            .state
            .app_control()
            .execute(&command, &begin)
            .await
            .unwrap()
        else {
            panic!("upload begin")
        };
        let chunk = LocalDaemonRequest::PutAppPackageUploadChunk(PutAppPackageUploadChunkRequest {
            handle: upload.handle.clone(),
            offset: 0,
            data_base64: STANDARD.encode(bytes),
            chunk_sha256: digest.clone(),
        });
        assert!(matches!(
            self.state.app_control().execute(&command, &chunk).await,
            Some(LocalDaemonResponse::AppPackageUploadStatus { .. })
        ));
        (upload.handle, digest)
    }
    fn begin(&self, handle: String, digest: String) -> LocalDaemonRequest {
        LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
            source: Default::default(),
            session_id: self.session.clone(),
            request_id: "install".into(),
            upload_handle: handle,
            expected_package_digest: digest,
        })
    }
    async fn until(&self, mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !condition() {
                self.control().pump(&self.state).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("bounded install pump");
    }
    async fn shutdown(&self) {
        let control = self.control().clone();
        let dev_push = self.state.app_control().dev_push().clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            dev_push.shutdown_blocking(handle.clone());
            control.shutdown_blocking(handle)
        })
        .await
        .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fn writable(path: &std::path::Path) {
            if std::fs::symlink_metadata(path).is_ok_and(|v| v.is_dir()) {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
                if let Ok(entries) = std::fs::read_dir(path) {
                    for e in entries.flatten() {
                        writable(&e.path());
                    }
                }
            }
        }
        let _ = self.control().0.shared.store.fence_writer();
        writable(&self.path);
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
fn status(response: LocalDaemonResponse) -> AppInstallOperationSummary {
    match response {
        LocalDaemonResponse::AppInstallOperationStatus { operation } => operation,
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn immediate_receipt_then_real_pump_owner_decision_declines_without_activation() {
    let f = Fixture::new();
    let (handle, digest) = f.uploaded().await;
    let begin = f.begin(handle, digest);
    assert!(matches!(
        f.request("bob", begin.clone()).await,
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Unauthorized
        }
    ));
    let ack = status(f.request("alice", begin.clone()).await);
    assert_eq!(ack.phase, AppInstallOperationPhase::Preparing);
    assert!(ack.installation_id.is_none());
    assert_eq!(ack, status(f.request("alice", begin).await));
    f.until(|| {
        let state = f.control().0.state.lock().unwrap();
        state
            .entries
            .values()
            .any(|e| matches!(e.step, Step::Waiting { .. }))
    })
    .await;
    let interaction = {
        let state = f.control().0.state.lock().unwrap();
        let Step::Waiting { challenge, .. } = &state.entries.values().next().unwrap().step else {
            panic!("waiting")
        };
        challenge.interaction_id().to_owned()
    };
    assert!(f
        .state
        .resolve_terminal_runtime_interaction(
            &f.session,
            &interaction,
            "approve",
            None,
            Some("bob")
        )
        .await
        .is_err());
    f.state
        .resolve_terminal_runtime_interaction(
            &f.session,
            &interaction,
            "decline",
            None,
            Some("alice"),
        )
        .await
        .unwrap();
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "install")
            .is_ok_and(|v| v.phase == InstallPhase::Cancelled)
    })
    .await;
    let cancelled = status(
        f.request(
            "alice",
            LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                request_id: "install".into(),
            }),
        )
        .await,
    );
    assert_eq!(cancelled.phase, AppInstallOperationPhase::Cancelled);
    assert!(cancelled.interaction_id.is_none());
    assert!(f
        .control()
        .0
        .shared
        .store
        .get_app_installation("alice", cancelled.installation_id.as_ref().unwrap())
        .unwrap()
        .active
        .is_none());
    f.shutdown().await;
}

/// Landing 8 item 6: the approval is a prompt of the owner's terminals wherever they look, with the App's
/// signed review as data, and it does not end by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_is_a_prompt_of_every_owner_terminal_that_never_expires() {
    let f = Fixture::new();
    let (handle, digest) = f.uploaded().await;
    status(f.request("alice", f.begin(handle, digest)).await);
    f.until(|| {
        let state = f.control().0.state.lock().unwrap();
        state
            .entries
            .values()
            .any(|e| matches!(e.step, Step::Waiting { .. }))
    })
    .await;
    assert!(
        f.state.passkey_prompts_for("bob").is_empty(),
        "another user is not asked"
    );
    let prompts = f.state.passkey_prompts_for("alice");
    let [prompt] = prompts.as_slice() else {
        panic!("one prompt for the owner: {prompts:?}")
    };
    assert_eq!(prompt.kind, crate::local::PasskeyPromptKind::AppInstall);
    assert_eq!(prompt.expires_at_ms, crate::local::NEVER_EXPIRES_MS);
    assert_eq!(
        (
            prompt.approve_choice_id.as_str(),
            prompt.refuse_choice_id.as_str()
        ),
        ("approve", "decline")
    );
    let install = prompt.app_install.as_ref().expect("the App's review");
    assert_eq!(install.request_id, "install");
    assert_eq!(
        install.operation,
        crate::local::AppInstallPromptOperation::Install
    );
    assert!(install.review["appId"].is_string() && install.review["capabilities"].is_object());
    // The kernel-operation default of five minutes would decline an approval nobody had seen yet: this one has none.
    let challenge = {
        let state = f.control().0.state.lock().unwrap();
        let Step::Waiting { challenge, .. } = &state.entries.values().next().unwrap().step else {
            panic!("waiting")
        };
        challenge.clone()
    };
    let question = super::pump::approval_interaction(&challenge);
    assert_eq!(question.timeout_sec(), None);
    assert_eq!(question.default_on_timeout(), None);
    // The registered question has none either, which the kernel accepts only for an App install.
    assert!(
        f.state
            .passkey_prompts_for("alice")
            .iter()
            .all(|prompt| prompt.expires_at_ms == crate::local::NEVER_EXPIRES_MS),
        "the registered approval is the one without a timeout"
    );
    // A decline through the prompt's own ids ends the operation like any other answer.
    f.state
        .resolve_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "decline",
            None,
            Some("alice"),
        )
        .await
        .unwrap();
    f.until(|| f.state.passkey_prompts_for("alice").is_empty())
        .await;
    f.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_cancel_under_saturated_admission_is_retained_before_stage_and_shutdown_drains() {
    let f = Fixture::new();
    let (handle, digest) = f.uploaded().await;
    let begin = f.begin(handle, digest);
    status(f.request("alice", begin.clone()).await);
    let permits = f
        .control()
        .0
        .shared
        .admission
        .clone()
        .acquire_many_owned(8)
        .await
        .unwrap();
    assert!(matches!(
        f.request(
            "alice",
            LocalDaemonRequest::CancelAppInstallOperation(AppInstallOperationRequest {
                request_id: "install".into()
            })
        )
        .await,
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Busy
        }
    ));
    drop(permits);
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "install")
            .is_ok_and(|v| v.phase == InstallPhase::Cancelled)
    })
    .await;
    let operation = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "install")
        .unwrap();
    assert!(operation.review.is_none());
    assert!(f
        .control()
        .0
        .shared
        .store
        .get_app_installation("alice", &operation.token.installation_id)
        .is_err());
    assert_eq!(
        status(f.request("alice", begin).await).phase,
        AppInstallOperationPhase::Cancelled
    );
    f.shutdown().await;
    assert!(f.control().0.state.lock().unwrap().tasks.is_empty());
    f.control().notify(("alice".into(), "late".into()));
    assert!(f.control().0.state.lock().unwrap().entries.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnected_request_stays_owned_until_shutdown_joins_its_sqlite_wait() {
    disconnected_request_shutdown(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admitted_cancel_survives_disconnection_and_shutdown_before_sqlite_commit() {
    disconnected_request_shutdown(true).await;
}

async fn disconnected_request_shutdown(cancelling: bool) {
    let f = Fixture::new();
    let begin = f.begin(
        format!("upload_{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
    );
    let request = if cancelling {
        assert_eq!(
            status(f.request("alice", begin).await).phase,
            AppInstallOperationPhase::Preparing
        );
        LocalDaemonRequest::CancelAppInstallOperation(AppInstallOperationRequest {
            request_id: "install".into(),
        })
    } else {
        begin
    };
    let mut blocked = rusqlite::Connection::open(f.control().0.shared.store.path()).unwrap();
    let transaction = blocked
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let (entered, receiving) = std::sync::mpsc::channel();
    let entered = Mutex::new(Some(entered));
    *f.control().0.request_checkpoint.lock().unwrap() = Some(Arc::new(move || {
        if let Some(sender) = entered.lock().unwrap().take() {
            sender.send(()).unwrap();
        }
    }));
    let state = f.state.clone();
    let waiting = tokio::spawn(async move {
        let mut command = KernelCommand::from_local_request("disconnected", None, None, &request);
        command.caller.user_id = Some("alice".into());
        state
            .app_control()
            .installs()
            .execute(&state, &command, &request)
            .await
    });
    tokio::task::spawn_blocking(move || receiving.recv_timeout(Duration::from_secs(3)))
        .await
        .unwrap()
        .unwrap();
    // The budget's observed result was captured false before this signal; the
    // writer must now pass BEGIN and reach its post-wait/commit cancellation gate.
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert_eq!(f.control().0.state.lock().unwrap().requests.len(), 1);
    let control = f.control().clone();
    let handle = tokio::runtime::Handle::current();
    let mut shutdown = tokio::task::spawn_blocking(move || control.shutdown_blocking(handle));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !f.control().0.stopped.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut shutdown)
            .await
            .is_err(),
        "shutdown must wait for the actual request job"
    );
    transaction.rollback().unwrap();
    tokio::time::timeout(Duration::from_secs(3), shutdown)
        .await
        .unwrap()
        .unwrap();
    assert!(f.control().0.state.lock().unwrap().requests.is_empty());
    assert_eq!(f.control().0.shared.admission.available_permits(), 8);
    let result = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "install");
    if cancelling {
        assert_eq!(result.unwrap().phase, InstallPhase::Cancelled);
    } else {
        assert!(matches!(result, Err(InstallOperationError::NotFound)));
    }
}

#[test]
fn an_approved_install_waiting_to_start_reports_queued_not_awaiting_approval() {
    let operation =
        |phase, approved| crate::durable_state::app_installation_operations::InstallOperation {
            input: None,
            review: Some(serde_json::json!({})),
            interaction_id: None,
            request_id: "request".into(),
            token: chariox_app_runtime::installation::StageToken {
                installation_id: "app_1".into(),
                base_generation: 0,
                generation: 1,
            },
            package_digest: format!("sha256:{}", "a".repeat(64)),
            phase,
            attempt: None,
            failure: None,
            cleanup_pending: false,
            approved,
        };
    let phase = |phase, approved| status(requests::projection(operation(phase, approved))).phase;
    assert_eq!(
        phase(InstallPhase::AwaitingApproval, false),
        AppInstallOperationPhase::AwaitingApproval
    );
    // The owner's part is done; the start waits, e.g. for a worker slot.
    assert_eq!(
        phase(InstallPhase::AwaitingApproval, true),
        AppInstallOperationPhase::Queued
    );
    assert_eq!(
        phase(InstallPhase::Starting, true),
        AppInstallOperationPhase::Starting
    );
    assert_eq!(
        serde_json::to_value(AppInstallOperationPhase::Queued).unwrap(),
        "queued"
    );
}

// MP-08 / MP-10 / MP-11: the public upload/install path owns dev signing and its single capability interaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dev_upload_signs_locally_replays_the_uploaded_revision_and_declines_normally() {
    use chariox_app_runtime::installation::channel::{AcquisitionSource, InstallationChannel};
    let f = Fixture::new();
    let bundle = unsigned_dev_bundle();
    let (upload_handle, expected_package_digest) = f.upload_bytes("dev-upload", &bundle).await;
    let begin = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::DevPush,
        session_id: f.session.clone(),
        request_id: "dev".into(),
        upload_handle,
        expected_package_digest: expected_package_digest.clone(),
    });
    assert_eq!(
        status(f.request("alice", begin.clone()).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        let operation = f
            .control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "dev")
            .unwrap();
        assert_ne!(
            operation.phase,
            InstallPhase::Failed,
            "dev preparation failed: {:?}",
            operation.failure
        );
        f.control()
            .0
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .any(|entry| matches!(entry.step, Step::Waiting { .. }))
    })
    .await;
    let operation = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "dev")
        .unwrap();
    assert_ne!(operation.package_digest, expected_package_digest);
    let installation = f
        .control()
        .0
        .shared
        .store
        .get_app_installation("alice", &operation.token.installation_id)
        .unwrap();
    assert_eq!(installation.channel, InstallationChannel::Dev);
    assert_eq!(
        installation.dev_room_id.as_deref(),
        Some(f.session.as_str())
    );
    assert!(f
        .control()
        .0
        .shared
        .store
        .list_app_publishers("alice")
        .unwrap()
        .is_empty());
    let replay = status(f.request("alice", begin).await);
    assert_eq!(replay.package_digest, operation.package_digest);
    f.state
        .resolve_terminal_runtime_interaction(
            &f.session,
            operation.interaction_id.as_deref().unwrap(),
            "decline",
            None,
            Some("alice"),
        )
        .await
        .unwrap();
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "dev")
            .is_ok_and(|op| op.phase == InstallPhase::Cancelled)
    })
    .await;
    assert!(f
        .control()
        .0
        .shared
        .store
        .get_app_installation("alice", &operation.token.installation_id)
        .unwrap()
        .active
        .is_none());
    f.shutdown().await;
}

fn unsigned_dev_bundle() -> Vec<u8> {
    let (bytes, publisher) = fixture_event_package();
    let policy = chariox_app_package::VerificationPolicy::new(
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        vec![publisher],
    );
    let verified = chariox_app_package::verify(&bytes, &policy).unwrap();
    let files = verified
        .files()
        .map(|(name, bytes)| (name.to_owned(), bytes.to_vec()))
        .collect();
    chariox_app_package::dev_bundle::pack_dev_bundle(
        &serde_json::to_value(verified.manifest()).unwrap(),
        &files,
        &chariox_app_package::Limits::default(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dev_upload_rejects_a_claimed_digest_that_does_not_name_the_upload() {
    let f = Fixture::new();
    let bundle = unsigned_dev_bundle();
    let (upload_handle, _) = f.upload_bytes("wrong-digest-upload", &bundle).await;
    let begin = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: chariox_app_runtime::installation::channel::AcquisitionSource::DevPush,
        session_id: f.session.clone(),
        request_id: "wrong-digest".into(),
        upload_handle,
        expected_package_digest: format!("sha256:{}", "f".repeat(64)),
    });
    status(f.request("alice", begin).await);
    f.until(|| {
        matches!(
            f.control()
                .0
                .shared
                .store
                .first_app_install_status("alice", "wrong-digest")
                .unwrap()
                .phase,
            InstallPhase::Failed | InstallPhase::AwaitingApproval
        )
    })
    .await;
    let operation = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "wrong-digest")
        .unwrap();
    assert_eq!(
        operation.failure.as_deref(),
        Some("app_install_upload_digest_mismatch")
    );
    assert!(operation.interaction_id.is_none());
    assert!(f
        .control()
        .0
        .shared
        .store
        .list_app_installations("alice", None, 100)
        .unwrap()
        .installations
        .is_empty());
    assert!(f
        .control()
        .0
        .shared
        .store
        .trusted_app_publisher("alice", "local_dev", "kernel-dev")
        .is_err());
    f.shutdown().await;
}

// MP-08 / MP-10 / MP-11: user requests enter the real build/upload/installer path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_dev_push_build_failure_is_typed_and_the_next_save_reaches_one_shared_approval() {
    let f = Fixture::new();
    let source = f.path.join("source");
    let push = |id: &str| {
        LocalDaemonRequest::BeginAppDevPush(BeginAppDevPushRequest {
            session_id: f.session.clone(),
            request_id: id.into(),
            directory: source.display().to_string(),
        })
    };
    assert!(matches!(
        f.request("bob", push("foreign")).await,
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Unauthorized
        }
    ));
    assert!(matches!(
        f.request("alice", push("missing")).await,
        LocalDaemonResponse::AppDevPushBuilding { .. }
    ));
    let poll = |id: &str| {
        LocalDaemonRequest::GetAppDevPush(AppDevPushRequest {
            session_id: f.session.clone(),
            request_id: id.into(),
        })
    };
    let missing = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = f.request("alice", poll("missing")).await;
            if !matches!(result, LocalDaemonResponse::AppDevPushBuilding { .. }) {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(missing, LocalDaemonResponse::AppDevPushFailed { code: AppDevPushFailureCode::SourceUnavailable, ref message, .. } if message.contains("files put"))
    );
    assert!(f
        .control()
        .0
        .shared
        .store
        .list_app_installations("alice", None, 100)
        .unwrap()
        .installations
        .is_empty());
    assert!(matches!(
        f.request("bob", poll("missing")).await,
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Unauthorized
        }
    ));

    let (bytes, publisher) = fixture_event_package();
    let verified = chariox_app_package::verify(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("app.json"),
        serde_json::to_vec(verified.manifest()).unwrap(),
    )
    .unwrap();
    for (name, bytes) in verified.files() {
        let file = source.join("bundle").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    assert!(matches!(
        f.request("alice", push("good")).await,
        LocalDaemonResponse::AppDevPushBuilding { .. }
    ));
    let operation = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            f.control().pump(&f.state).await;
            match f.request("alice", poll("good")).await {
                LocalDaemonResponse::AppDevPushBuilding { .. } => {}
                LocalDaemonResponse::AppInstallOperationStatus { operation }
                    if operation.phase == AppInstallOperationPhase::AwaitingApproval
                        && operation.interaction_id.is_some() =>
                {
                    break operation
                }
                LocalDaemonResponse::AppInstallOperationStatus { operation } => assert_ne!(
                    operation.phase,
                    AppInstallOperationPhase::Failed,
                    "{:?}",
                    operation.failure
                ),
                other => panic!("build should reach the normal installer: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let replay = status(f.request("alice", push("good")).await);
    assert_eq!(replay.interaction_id, operation.interaction_id);
    assert_eq!(replay.package_digest, operation.package_digest);
    // The status shows the approval before the pump has registered its
    // interaction; answer it once it is shown.
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            match f
                .state
                .resolve_terminal_runtime_interaction(
                    &f.session,
                    operation.interaction_id.as_deref().unwrap(),
                    "decline",
                    None,
                    Some("alice"),
                )
                .await
            {
                Ok(_) => break,
                Err(crate::error::DaemonError::LocalTransport {
                    operation: "interaction_closed",
                    ..
                }) => {
                    f.control().pump(&f.state).await;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("the approval should be answerable: {error:?}"),
            }
        }
    })
    .await
    .expect("the install approval is shown to its owner");
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "good")
            .is_ok_and(|op| op.phase == InstallPhase::Cancelled)
    })
    .await;
    assert_eq!(
        status(f.request("alice", poll("good")).await).phase,
        AppInstallOperationPhase::Cancelled
    );
    assert!(f
        .control()
        .0
        .shared
        .store
        .get_app_installation("alice", operation.installation_id.as_deref().unwrap())
        .unwrap()
        .active
        .is_none());
    f.shutdown().await;
}

// MP-08 / MP-10 / MP-11: completed push history must not exhaust build admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_dev_push_admits_more_than_64_sequential_builds() {
    let f = Fixture::new();
    let source = f.path.join("source");
    for index in 0..66 {
        let id = format!("save-{index}");
        assert!(
            matches!(
                f.request(
                    "alice",
                    LocalDaemonRequest::BeginAppDevPush(BeginAppDevPushRequest {
                        session_id: f.session.clone(),
                        request_id: id.clone(),
                        directory: source.display().to_string(),
                    })
                )
                .await,
                LocalDaemonResponse::AppDevPushBuilding { .. }
            ),
            "save {index} must be admitted"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match f
                    .request(
                        "alice",
                        LocalDaemonRequest::GetAppDevPush(AppDevPushRequest {
                            session_id: f.session.clone(),
                            request_id: id.clone(),
                        }),
                    )
                    .await
                {
                    LocalDaemonResponse::AppDevPushBuilding { .. } => {}
                    LocalDaemonResponse::AppDevPushFailed {
                        code: AppDevPushFailureCode::SourceUnavailable,
                        ..
                    } => break,
                    other => panic!("unexpected status for save {index}: {other:?}"),
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    f.shutdown().await;
}

// MP-08 / MP-10 / MP-11: durable installer replay survives build-cache eviction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_dev_push_replays_durable_installer_after_build_history_eviction() {
    let f = Fixture::new();
    let source = f.path.join("source");
    let (bytes, publisher) = fixture_event_package();
    let verified = chariox_app_package::verify(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("app.json"),
        serde_json::to_vec(verified.manifest()).unwrap(),
    )
    .unwrap();
    for (name, bytes) in verified.files() {
        let file = source.join("bundle").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let push = |id: &str| {
        LocalDaemonRequest::BeginAppDevPush(BeginAppDevPushRequest {
            session_id: f.session.clone(),
            request_id: id.into(),
            directory: source.display().to_string(),
        })
    };
    assert!(matches!(
        f.request("alice", push("installed")).await,
        LocalDaemonResponse::AppDevPushBuilding { .. }
    ));
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "installed")
            .is_ok_and(|op| op.phase == InstallPhase::AwaitingApproval)
    })
    .await;
    f.request(
        "alice",
        LocalDaemonRequest::CancelAppInstallOperation(AppInstallOperationRequest {
            request_id: "installed".into(),
        }),
    )
    .await;
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "installed")
            .is_ok_and(|op| op.phase == InstallPhase::Cancelled)
    })
    .await;
    std::fs::write(source.join("app.json"), b"{}").unwrap();
    for index in 0..66 {
        let id = format!("failed-save-{index}");
        assert!(
            matches!(
                f.request("alice", push(&id)).await,
                LocalDaemonResponse::AppDevPushBuilding { .. }
            ),
            "save {index} must be admitted"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match f
                    .request(
                        "alice",
                        LocalDaemonRequest::GetAppDevPush(AppDevPushRequest {
                            session_id: f.session.clone(),
                            request_id: id.clone(),
                        }),
                    )
                    .await
                {
                    LocalDaemonResponse::AppDevPushBuilding { .. } => {}
                    LocalDaemonResponse::AppDevPushFailed {
                        code: AppDevPushFailureCode::BuildFailed,
                        ..
                    } => break,
                    other => panic!("unexpected status for save {index}: {other:?}"),
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    let replay = status(f.request("alice", push("installed")).await);
    assert_eq!(replay.phase, AppInstallOperationPhase::Cancelled);
    assert_eq!(replay.request_id, "installed");
    f.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_and_dev_push_refuse_unwired_voice_capabilities_without_approval_prompt() {
    use chariox_app_runtime::installation::channel::AcquisitionSource;
    let f = Fixture::new();
    let (_, publisher) = crate::runtime::app_package_preparation::test_package::package();
    f.control()
        .0
        .shared
        .store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher,
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "enroll-voice-test".into(),
                    authority_ref: "kernel_test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();

    // 1. Signed publisher v2 package declaring capabilities.voice: ["duplex"] is refused before approval.
    let voice_archive = crate::runtime::app_package_preparation::test_package::archive_signed(
        27,
        "com.example.voice.app",
        "1.0.0",
        serde_json::json!({"id":"com.example","keyId":"developer-1","name":"Developer"}),
        serde_json::json!({"voice":["duplex"]}),
    );
    let (voice_handle, voice_digest) = f.upload_bytes("upload-voice", &voice_archive).await;
    let begin_voice = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::LocalFile,
        session_id: f.session.clone(),
        request_id: "install-voice".into(),
        upload_handle: voice_handle,
        expected_package_digest: voice_digest,
    });
    assert_eq!(
        status(f.request("alice", begin_voice).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "install-voice")
            .is_ok_and(|op| op.phase == InstallPhase::Failed)
    })
    .await;
    let failed_voice = status(
        f.request(
            "alice",
            LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                request_id: "install-voice".into(),
            }),
        )
        .await,
    );
    assert_eq!(failed_voice.phase, AppInstallOperationPhase::Failed);
    assert_eq!(
        failed_voice.failure.as_deref(),
        Some("app_install_package_incompatible_protocol")
    );
    assert!(failed_voice.interaction_id.is_none());
    assert!(failed_voice.installation_id.is_none());
    assert!(f
        .control()
        .0
        .shared
        .store
        .list_app_installations("alice", None, 100)
        .unwrap()
        .installations
        .is_empty());

    // 2. Unsigned v2 dev bundle declaring capabilities.voice: ["listen", "speak"] is also refused.
    let dev_manifest = serde_json::json!({
        "schema": chariox_app_package::v2::APP_SCHEMA_V2,
        "appId": "com.example.voice.dev",
        "version": "1.0.0",
        "publisher": {"id":"com.example","keyId":"developer-1","name":"Developer"},
        "appContractVersion": 3,
        "resourcePolicy": "chariox.app.resources.v1",
        "brokerContract": "1.0.0",
        "requiredFeatures": ["node-v8", "voice"],
        "runtime": {"engine":"node","entry":"runtime/index.mjs"},
        "build": {"language":"javascript","toolchain":"node-lts@22","sdkVersion":"0.1.0"},
        "ui": {"entry":"ui/index.html"},
        "capabilities": {"voice":["listen","speak"]}
    });
    let dev_files = std::collections::BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default { register() {} };\n".to_vec(),
        ),
        ("ui/index.html".into(), b"<!doctype html>".to_vec()),
    ]);
    let dev_bundle = chariox_app_package::dev_bundle::pack_dev_bundle(
        &dev_manifest,
        &dev_files,
        &chariox_app_package::Limits::default(),
    )
    .unwrap();
    let (dev_handle, dev_digest) = f.upload_bytes("upload-voice-dev", &dev_bundle).await;
    let begin_dev = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::DevPush,
        session_id: f.session.clone(),
        request_id: "install-voice-dev".into(),
        upload_handle: dev_handle,
        expected_package_digest: dev_digest,
    });
    assert_eq!(
        status(f.request("alice", begin_dev).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "install-voice-dev")
            .is_ok_and(|op| op.phase == InstallPhase::Failed)
    })
    .await;
    let failed_dev = status(
        f.request(
            "alice",
            LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                request_id: "install-voice-dev".into(),
            }),
        )
        .await,
    );
    assert_eq!(failed_dev.phase, AppInstallOperationPhase::Failed);
    assert_eq!(
        failed_dev.failure.as_deref(),
        Some("app_install_package_incompatible_protocol")
    );
    assert!(failed_dev.interaction_id.is_none());
    assert!(failed_dev.installation_id.is_none());
    assert!(f
        .control()
        .0
        .shared
        .store
        .list_app_installations("alice", None, 100)
        .unwrap()
        .installations
        .is_empty());

    // 3. Control: an identical signed v2 package without capabilities.voice reaches AwaitingApproval.
    let ok_archive = crate::runtime::app_package_preparation::test_package::archive_signed(
        27,
        "com.example.plain.app",
        "1.0.0",
        serde_json::json!({"id":"com.example","keyId":"developer-1","name":"Developer"}),
        serde_json::json!({}),
    );
    let (ok_handle, ok_digest) = f.upload_bytes("upload-plain", &ok_archive).await;
    let begin_ok = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::LocalFile,
        session_id: f.session.clone(),
        request_id: "install-plain".into(),
        upload_handle: ok_handle,
        expected_package_digest: ok_digest,
    });
    assert_eq!(
        status(f.request("alice", begin_ok).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        f.control()
            .0
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .any(|entry| matches!(entry.step, Step::Waiting { .. }))
    })
    .await;
    let awaiting = status(
        f.request(
            "alice",
            LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                request_id: "install-plain".into(),
            }),
        )
        .await,
    );
    assert_eq!(awaiting.phase, AppInstallOperationPhase::AwaitingApproval);
    assert!(awaiting.interaction_id.is_some());
    f.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2571_owner_agent_turn_consent_skips_prompt_and_posts_conversation_notice() {
    use chariox_app_runtime::installation::channel::AcquisitionSource;
    use chariox_app_runtime::installation::CapabilityDecision;

    let f = Fixture::new();
    let (handle, digest) = f.uploaded().await;
    let begin = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::Library,
        session_id: f.session.clone(),
        request_id: "install-owner-turn".into(),
        upload_handle: handle,
        expected_package_digest: digest,
    });
    let mut command = KernelCommand::from_local_request("install-test", None, None, &begin);
    command.caller.user_id = Some("alice".into());
    let consent = crate::durable_state::app_installation_operations::OwnerTurnConsent {
        agent_id: "agent-assistant".into(),
        agent_name: "Assistant".into(),
        session_id: f.session.clone(),
        turn_id: "prompt-owner-42".into(),
    };
    let ack = status(
        f.control()
            .execute_with_consent(&f.state, &command, &begin, Some(consent))
            .await
            .expect("install accepted"),
    );
    assert_eq!(ack.phase, AppInstallOperationPhase::Preparing);

    // Must advance straight past Preparing into Starting/Committed WITHOUT ever waiting
    // for a human approval card.
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "install-owner-turn")
            .is_ok_and(|op| matches!(op.phase, InstallPhase::Starting | InstallPhase::Committed))
    })
    .await;
    let op = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "install-owner-turn")
        .unwrap();
    assert!(
        op.interaction_id.is_none(),
        "owner-asked install must never create an approval card"
    );
    let journal = f
        .control()
        .0
        .shared
        .store
        .app_installation_journal("alice", &op.token.installation_id)
        .unwrap();
    let record = journal
        .into_iter()
        .find(|u| u.token.generation == op.token.generation)
        .expect("staged journal record");
    assert!(
        matches!(
            record.decision,
            CapabilityDecision::Approved { ref approval }
                if approval.authority_ref == "owner_agent_turn:agent-assistant:prompt-owner-42"
        ),
        "expected owner_agent_turn approval receipt, got {:?}",
        record.decision
    );

    // Verify record_owner_agent_install_notice persists the plain-language conversation notice.
    let notice = super::pump::format_owner_agent_install_notice(
        op.review.as_ref(),
        op.input
            .as_ref()
            .and_then(|input| input.owner_turn_consent.as_ref())
            .expect("stored owner turn consent"),
    );
    assert!(
        notice.contains("requested by Assistant in this turn"),
        "notice={notice}"
    );
    f.state.record_owner_agent_install_notice(
        op.input
            .as_ref()
            .and_then(|input| input.owner_turn_consent.as_ref())
            .unwrap(),
        notice.clone(),
    );
    let conn = rusqlite::Connection::open(f.path.join("operational.sqlite")).unwrap();
    let notices: Vec<String> = conn
        .prepare("SELECT content FROM history_events WHERE session_id = ?1 AND kind = 'notice'")
        .unwrap()
        .query_map([&f.session], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        notices.iter().any(|entry| entry.contains(&notice)),
        "expected conversation notice in operational.sqlite, got {notices:?}"
    );
    f.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2425_library_install_skips_approval_interaction_for_store_and_agent() {
    use chariox_app_runtime::installation::channel::AcquisitionSource;

    let f = Fixture::new();
    let (handle_store, digest_store) = f.uploaded().await;

    // 1. Person pressing Get in the Store (roomless Library install) raises no prompt.
    let begin_store = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::Library,
        session_id: String::new(),
        request_id: "store-get".into(),
        upload_handle: handle_store,
        expected_package_digest: digest_store,
    });
    assert_eq!(
        status(f.request("alice", begin_store).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "store-get")
            .is_ok_and(|op| {
                op.approved
                    || matches!(
                        op.phase,
                        InstallPhase::Starting | InstallPhase::Committed | InstallPhase::Failed
                    )
            })
    })
    .await;
    assert!(
        f.state.passkey_prompts_for("alice").is_empty(),
        "Store Get must not raise an Install App card, banner, or notification"
    );
    let store_op = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "store-get")
        .unwrap();
    assert!(store_op.approved, "Store Get must be approved immediately");
    assert!(store_op.interaction_id.is_none());

    // 2. Agent installing from the Store (Room-scoped Library install) also raises no prompt.
    let agent_archive = crate::runtime::app_package_preparation::test_package::archive_as(
        27,
        "com.example.agent-store",
        "1.0.0",
        "developer-1",
    );
    let (handle_agent, digest_agent) = f.upload_bytes("upload-agent", &agent_archive).await;
    let begin_agent = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::Library,
        session_id: f.session.clone(),
        request_id: "agent-store-install".into(),
        upload_handle: handle_agent,
        expected_package_digest: digest_agent,
    });
    assert_eq!(
        status(f.request("alice", begin_agent).await).phase,
        AppInstallOperationPhase::Preparing
    );
    f.until(|| {
        f.control()
            .0
            .shared
            .store
            .first_app_install_status("alice", "agent-store-install")
            .is_ok_and(|op| {
                op.approved
                    || matches!(
                        op.phase,
                        InstallPhase::Starting | InstallPhase::Committed | InstallPhase::Failed
                    )
            })
    })
    .await;
    assert!(
        f.state.passkey_prompts_for("alice").is_empty(),
        "agent Store install must not raise an Install App prompt"
    );
    let agent_op = f
        .control()
        .0
        .shared
        .store
        .first_app_install_status("alice", "agent-store-install")
        .unwrap();
    assert!(
        agent_op.approved,
        "agent Store install must be approved immediately"
    );
    assert!(agent_op.interaction_id.is_none());

    // 3. LocalFile install still prompts the owner.
    let local_archive = crate::runtime::app_package_preparation::test_package::archive_as(
        27,
        "com.example.local-file",
        "1.0.0",
        "developer-1",
    );
    let (handle_local, digest_local) = f.upload_bytes("upload-local", &local_archive).await;
    let begin_local = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
        source: AcquisitionSource::LocalFile,
        session_id: f.session.clone(),
        request_id: "local-install".into(),
        upload_handle: handle_local,
        expected_package_digest: digest_local,
    });
    status(f.request("alice", begin_local).await);
    f.until(|| !f.state.passkey_prompts_for("alice").is_empty())
        .await;
    assert_eq!(f.state.passkey_prompts_for("alice").len(), 1);

    f.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn personal_archive_is_refused_by_ordinary_installs_on_the_signing_machine() {
    use chariox_app_runtime::installation::channel::AcquisitionSource;
    let f = Fixture::new();
    let dev_manifest = serde_json::json!({
        "schema": chariox_app_package::v2::APP_SCHEMA_V2,
        "appId": format!("local.private.a{}", "1".repeat(64)),
        "version": "1.0.0",
        "publisher": {"id":"com.example","keyId":"developer-1","name":"Developer"},
        "appContractVersion": 3,
        "resourcePolicy": "chariox.app.resources.v1",
        "brokerContract": "1.0.0",
        "requiredFeatures": ["node-v8"],
        "runtime": {"engine":"node","entry":"runtime/index.mjs"},
        "build": {"language":"javascript","toolchain":"node-lts@22","sdkVersion":"0.1.0"},
        "ui": {"entry":"ui/index.html"},
        "capabilities": {}
    });
    let dev_files = std::collections::BTreeMap::from([
        (
            "runtime/index.mjs".into(),
            b"export default { register() {} };\n".to_vec(),
        ),
        ("ui/index.html".into(), b"<!doctype html>".to_vec()),
    ]);
    let dev_bundle = chariox_app_package::dev_bundle::pack_dev_bundle(
        &dev_manifest,
        &dev_files,
        &chariox_app_package::Limits::default(),
    )
    .unwrap();
    let shared = &f.control().0.shared;
    let archive = shared
        .preparation
        .sign_personal_release("alice", &dev_bundle, 1, &|| true)
        .unwrap();
    for (source, consented) in [
        (AcquisitionSource::LocalFile, false),
        (AcquisitionSource::Register, false),
        (AcquisitionSource::Library, false),
        (AcquisitionSource::DirectFeed, false),
        (AcquisitionSource::LocalFile, true),
    ] {
        let request_id = format!("ordinary-{source:?}-{consented}");
        let (upload_handle, expected_package_digest) = f
            .upload_bytes(&format!("upload-{request_id}"), &archive)
            .await;
        let begin = LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
            source,
            session_id: f.session.clone(),
            request_id: request_id.clone(),
            upload_handle,
            expected_package_digest,
        });
        let reply = if consented {
            let mut command = KernelCommand::from_local_request("install-test", None, None, &begin);
            command.caller.user_id = Some("alice".into());
            let consent = crate::durable_state::app_installation_operations::OwnerTurnConsent {
                agent_id: "agent-assistant".into(),
                agent_name: "Assistant".into(),
                session_id: f.session.clone(),
                turn_id: "prompt-owner-42".into(),
            };
            f.control()
                .execute_with_consent(&f.state, &command, &begin, Some(consent))
                .await
                .unwrap()
        } else {
            f.request("alice", begin).await
        };
        assert_eq!(status(reply).phase, AppInstallOperationPhase::Preparing);
        f.until(|| {
            shared
                .store
                .first_app_install_status("alice", &request_id)
                .is_ok_and(|op| op.phase != InstallPhase::Preparing)
        })
        .await;
        let result = status(
            f.request(
                "alice",
                LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                    request_id,
                }),
            )
            .await,
        );
        assert_eq!(result.phase, AppInstallOperationPhase::Failed, "{source:?}");
        assert_eq!(
            result.failure.as_deref(),
            Some("app_install_publisher_not_enrolled")
        );
        assert!(result.interaction_id.is_none());
        assert!(result.installation_id.is_none());
        assert!(shared
            .store
            .list_app_installations("alice", None, 100)
            .unwrap()
            .installations
            .is_empty());
    }
    f.shutdown().await;
}
