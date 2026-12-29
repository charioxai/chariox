// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[tokio::test]
async fn revoke_after_pending_read_does_not_leave_a_stale_file_interaction() {
    use crate::durable_state::app_file_grants::{FileGrantCommand, FilePick, PickState};
    let worktree = crate::test_support::TestWorktree::new("file-revoke-prompt-race");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    rusqlite::Connection::open(store.path()).unwrap().execute(
        "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json) VALUES('docs','com.example.docs',?1,3,3,'{}')", [&owner]
    ).unwrap();
    let now = crate::session::unix_epoch_ms();
    store
        .app_file_grant(FileGrantCommand::Create(FilePick {
            operation_id: "revoke-race".into(),
            owner: owner.clone(),
            installation: "docs".into(),
            generation: 3,
            accept: vec![],
            multiple: false,
            state: PickState::Pending,
            expires_ms: now + 300_000,
            grants: vec![],
        }))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let read = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let pump_runtime = runtime.clone();
    let pump_read = read.clone();
    let pump_resume = resume.clone();
    let pump = tokio::spawn(async move {
        pump_runtime
            .app_file_pick_pass_with_read_barrier(now, pump_read, pump_resume)
            .await;
    });
    read.notified().await;
    assert_eq!(
        runtime
            .revoke_app_file_grants(
                owner.clone(),
                "docs".into(),
                crate::local::RevokeAppFileGrantsRequest {
                    installation_id: "docs".into(),
                    operation_id: Some("revoke-race".into()),
                }
            )
            .await
            .unwrap(),
        crate::local::LocalDaemonResponse::AppFileGrantsRevoked {
            installation_id: "docs".into(),
            requests: 1,
            files: 0
        }
    );
    resume.notify_one();
    pump.await.unwrap();
    let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
    let active = snapshot
        .active_interactions()
        .iter()
        .any(|interaction| interaction.id() == "app_file_pick_revoke-race");
    // Close a failed baseline's synthetic interaction before reporting its result.
    if active {
        runtime
            .timeout_runtime_interaction(&session_id, "app_file_pick_revoke-race")
            .await
            .unwrap();
    }
    assert!(
        !active,
        "a revoked pick must not reappear after stale pending registration"
    );
    assert!(
        runtime
            .app_control()
            .validation_prompt_session("revoke-race")
            .is_none(),
        "ended pick releases its prompt slot"
    );
}

#[tokio::test]
async fn a_request_that_ended_without_the_owner_closes_its_prompt_at_the_next_pass() {
    use crate::durable_state::app_file_grants::{FileGrantCommand, FilePick, PickState};
    let worktree = crate::test_support::TestWorktree::new("file-ended-prompt");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    rusqlite::Connection::open(store.path()).unwrap().execute(
        "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json) VALUES('docs','com.example.docs',?1,3,3,'{}')", [&owner]
    ).unwrap();
    let now = crate::session::unix_epoch_ms();
    store
        .app_file_grant(FileGrantCommand::Create(FilePick {
            operation_id: "file-pick-ended".into(),
            owner: owner.clone(),
            installation: "docs".into(),
            generation: 3,
            accept: vec![],
            multiple: false,
            state: PickState::Pending,
            expires_ms: now + 300_000,
            grants: vec![],
        }))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let shown = |runtime: &KernelRuntimeState| {
        runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|interaction| interaction.id() == "app_file_pick_file-pick-ended")
    };
    runtime.app_file_pick_pass(now).await;
    assert!(
        shown(&runtime),
        "the owner is asked while the request is open"
    );
    // Protocol 1024: `app_file_pick` Inbox interaction carries structured `installation_id`.
    {
        let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
        let card = snapshot
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == "app_file_pick_file-pick-ended")
            .expect("app_file_pick interaction present");
        assert_eq!(card.installation_id(), Some("docs"));
        let wire = serde_json::to_value(card).unwrap();
        assert_eq!(wire["installation_id"], "docs");
    }
    // The call that waited for the choice went away: the App ends the request, the owner has not answered.
    store
        .revoke_app_file_grants(FileGrantCommand::Revoke {
            owner,
            installation: "docs".into(),
            operation_id: Some("file-pick-ended".into()),
            now_ms: now,
        })
        .unwrap();
    runtime.app_file_pick_pass(now + 1).await;
    let still_shown = shown(&runtime);
    if still_shown {
        runtime
            .timeout_runtime_interaction(&session_id, "app_file_pick_file-pick-ended")
            .await
            .unwrap();
    }
    assert!(!still_shown, "an ended request no longer asks the owner");
}

fn cached_v2_folder_component() -> &'static [u8] {
    static COMPONENT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    COMPONENT.get_or_init(|| {
        use wit_component::{
            dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding,
        };
        use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/app-wit");
        let mut resolve = Resolve::default();
        resolve.push_dir(root.join("wit")).unwrap();
        let source = std::fs::read_to_string(root.join("tests/fixtures/v1.wit")).unwrap();
        let package = resolve.push_str("probe.wit", &source).unwrap();
        let world = resolve.select_world(&[package], Some("probe")).unwrap();
        let mut module = dummy_module(
            &resolve,
            world,
            ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
        );
        embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
            .unwrap();
        ComponentEncoder::default()
            .module(&module)
            .unwrap()
            .validate(true)
            .encode()
            .unwrap()
    })
}

fn pack_signed_docs_app(
    version: &str,
    external_files: Vec<chariox_app_package::ExternalFileAccess>,
) -> (Vec<u8>, chariox_app_package::TrustedPublisher) {
    use chariox_app_package::{v2, Capabilities, Limits, TrustedPublisher};
    use ed25519_dalek::SigningKey;
    use std::collections::BTreeMap;

    let key = SigningKey::from_bytes(&[83; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example".into(),
        key_id: "folder-key".into(),
        public_key: key.verifying_key(),
    };
    let capabilities = Capabilities {
        external_files,
        ..Capabilities::default()
    };
    let mut manifest: v2::ManifestV2 = serde_json::from_value(serde_json::json!({
        "schema": v2::APP_SCHEMA_V2,
        "appId": "com.example.docs",
        "displayName": "Docs",
        "version": version,
        "publisher": {
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Developer"
        },
        "appContractVersion": v2::APP_CONTRACT_VERSION_V2,
        "resourcePolicy": chariox_app_package::RESOURCE_POLICY,
        "world": v2::APP_WORLD,
        "requiredFeatures": ["wasm-component"],
        "runtime": { "engine": "wasm", "component": "runtime/app.wasm" },
        "build": {
            "language": "fixture",
            "toolchain": "wit-component",
            "sdkVersion": "1.0.0"
        },
        "ui": { "entry": "ui/index.html" },
        "capabilities": capabilities
    }))
    .unwrap();
    manifest.required_features = manifest.derive_features();
    let bytes = v2::pack(
        &manifest,
        &BTreeMap::from([
            (
                "runtime/app.wasm".into(),
                cached_v2_folder_component().to_vec(),
            ),
            (
                "ui/index.html".into(),
                b"<!doctype html><p>Docs</p>".to_vec(),
            ),
        ]),
        &key,
        &[],
        &Limits::default(),
    )
    .unwrap();
    (bytes, publisher)
}

fn install_or_upgrade_signed_docs_app(
    store: &crate::durable_state::DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    version: &str,
    expected_generation: Option<u64>,
    external_files: Vec<chariox_app_package::ExternalFileAccess>,
) -> (Vec<u8>, chariox_app_package::TrustedPublisher) {
    use crate::durable_state::{
        app_installation_staging::AppVerifiedInstallationMutation,
        app_publishers::AppPublisherMutation,
        apps::{AppRegistryMutation, AppRegistryOutcome},
    };
    use chariox_app_package::{verify_app, VerificationPolicy};
    use chariox_app_runtime::{
        installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
        publisher_trust::TrustDecision,
        release_store::{ReleaseStore, StageBudget},
    };

    let (bytes, publisher) = pack_signed_docs_app(version, external_files);
    let verified = verify_app(
        &bytes,
        &VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher.clone()],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
            StageBudget {
                max_stage_bytes: 2 * 1024 * 1024,
                reserved_bytes: 2 * 1024 * 1024,
                host_reserve_bytes: 2 * 1024 * 1024,
            },
        )
        .unwrap();
    let _ = store.mutate_app_publisher(
        owner,
        AppPublisherMutation::Enroll {
            publisher: publisher.clone(),
            expected_revision: 0,
            decision: TrustDecision {
                decision_id: "enroll-folder-test".into(),
                authority_ref: "kernel-test".into(),
            },
            now_ms: 1,
        },
    );
    let trust = store
        .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let mutation = match expected_generation {
        None => AppVerifiedInstallationMutation::CreateAndStage {
            installation_id: installation_id.into(),
            candidate,
            now_ms: 2,
        },
        Some(expected_generation) => AppVerifiedInstallationMutation::Stage {
            installation_id: installation_id.into(),
            expected_generation,
            candidate,
            now_ms: 10,
        },
    };
    let AppRegistryOutcome::Update(staged) = store
        .mutate_verified_app_installation(owner, mutation)
        .unwrap()
    else {
        panic!("expected staged update");
    };
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::Decide {
                token: staged.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: format!("approve-{installation_id}-{version}"),
                        authority_ref: "kernel-test".into(),
                    },
                },
                now_ms: 11,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::Quiesce {
                token: staged.token.clone(),
                now_ms: 12,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::MarkPrepared {
                token: staged.token.clone(),
                now_ms: 13,
            },
        )
        .unwrap();
    store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Commit {
                token: staged.token,
                now_ms: 14,
            },
        )
        .unwrap();
    (bytes, publisher)
}

pub(super) fn seed_active_app_installation(
    store: &crate::durable_state::DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
) {
    use chariox_app_package::ExternalFileAccess;
    install_or_upgrade_signed_docs_app(
        store,
        owner,
        installation_id,
        "1.0.0",
        None,
        vec![
            ExternalFileAccess::UserSelected,
            ExternalFileAccess::UserFolder,
        ],
    );
}

#[tokio::test]
async fn open_app_external_files_admits_usable_grants_and_enforces_owner_and_limits() {
    use crate::durable_state::app_file_grants::FileGrantCommand;
    use crate::local::{
        AppExternalFileInput, AppFileGestureKind, AppRequestErrorCode, LocalDaemonRequest,
        LocalDaemonResponse, OpenAppExternalFilesRequest,
    };
    use crate::runtime::command::{KernelCommand, KernelCommandSource};
    use base64::{engine::general_purpose::STANDARD, Engine};

    let worktree = crate::test_support::TestWorktree::new("open-external-files");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    seed_active_app_installation(&store, &owner, "docs");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // 1. Owner drop gesture admits file copies and returns opaque grant IDs usable via Claim.
    let drop_req = LocalDaemonRequest::OpenAppExternalFiles(OpenAppExternalFilesRequest {
        installation_id: "docs".into(),
        session_id: Some(session_id.clone()),
        gesture: AppFileGestureKind::Drop,
        files: vec![
            AppExternalFileInput {
                name: "notes.md".into(),
                contents_base64: STANDARD.encode(b"# Hello from drop"),
                mime_type: Some("text/markdown".into()),
            },
            AppExternalFileInput {
                name: "data.json".into(),
                contents_base64: STANDARD.encode(br#"{"ok":true}"#),
                mime_type: Some("application/json".into()),
            },
        ],
    });
    let owner_cmd = KernelCommand::from_local_request("cmd-drop-1", None, None, &drop_req);
    let reply = runtime
        .execute_app_control_request(&owner_cmd, &drop_req)
        .await
        .expect("handled");
    let LocalDaemonResponse::AppExternalFilesOpened {
        installation_id,
        operation_id,
        grant_ids,
    } = reply
    else {
        panic!("expected AppExternalFilesOpened, got {reply:?}");
    };
    assert_eq!(installation_id, "docs");
    assert!(operation_id.starts_with("file-open-"));
    assert_eq!(grant_ids.len(), 2);

    let claimed = store
        .claim_app_file_grant(FileGrantCommand::Claim {
            owner: owner.clone(),
            installation: "docs".into(),
            grant_id: grant_ids[0].clone(),
            now_ms: crate::session::unix_epoch_ms(),
        })
        .expect("signed App must be able to claim admitted external file grant");
    assert_eq!(claimed.name, "notes.md");
    assert_eq!(claimed.contents, b"# Hello from drop");

    // 2. OpenWith without session_id also succeeds for release installations.
    let open_with_req = LocalDaemonRequest::OpenAppExternalFiles(OpenAppExternalFilesRequest {
        installation_id: "docs".into(),
        session_id: None,
        gesture: AppFileGestureKind::OpenWith,
        files: vec![AppExternalFileInput {
            name: "brief.txt".into(),
            contents_base64: STANDARD.encode(b"brief"),
            mime_type: None,
        }],
    });
    let open_cmd = KernelCommand::from_local_request("cmd-open-1", None, None, &open_with_req);
    assert!(matches!(
        runtime
            .execute_app_control_request(&open_cmd, &open_with_req)
            .await,
        Some(LocalDaemonResponse::AppExternalFilesOpened { grant_ids, .. }) if grant_ids.len() == 1
    ));

    // 3. Non-owner caller is rejected with Unauthorized.
    let mut non_owner_cmd = KernelCommand::from_local_request_with_source(
        "cmd-non-owner",
        KernelCommandSource::RelayClient,
        None,
        None,
        &open_with_req,
    );
    non_owner_cmd.caller.user_id = Some("mallory".into());
    assert_eq!(
        runtime
            .execute_app_control_request(&non_owner_cmd, &open_with_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::NotFound,
        })
    );

    // 4. Path-traversal filename is rejected with InvalidRequest.
    let bad_name_req = LocalDaemonRequest::OpenAppExternalFiles(OpenAppExternalFilesRequest {
        installation_id: "docs".into(),
        session_id: None,
        gesture: AppFileGestureKind::Drop,
        files: vec![AppExternalFileInput {
            name: "../etc/passwd".into(),
            contents_base64: STANDARD.encode(b"x"),
            mime_type: None,
        }],
    });
    let bad_cmd = KernelCommand::from_local_request("cmd-bad-name", None, None, &bad_name_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&bad_cmd, &bad_name_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::InvalidRequest,
        })
    );
}

#[tokio::test]
async fn open_app_external_files_rejects_missing_user_selected_capability_and_revoked_publisher() {
    use crate::durable_state::app_publishers::AppPublisherMutation;
    use crate::local::{
        AppExternalFileInput, AppFileGestureKind, AppRequestErrorCode, LocalDaemonRequest,
        LocalDaemonResponse, OpenAppExternalFilesRequest,
    };
    use crate::runtime::command::KernelCommand;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use chariox_app_package::ExternalFileAccess;
    use chariox_app_runtime::publisher_trust::TrustDecision;

    let worktree = crate::test_support::TestWorktree::new("open-external-files-capability");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    // 1. Active signed installation WITHOUT `externalFiles: ["user_selected"]` (folder-only).
    install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "docs-no-user-selected",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserFolder],
    );
    // 2. Active signed installation WITH `externalFiles: ["user_selected"]`, later publisher-revoked.
    let (_bytes, publisher) = install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "docs-revoked-pub",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserSelected],
    );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let make_drop = |inst: &str| {
        LocalDaemonRequest::OpenAppExternalFiles(OpenAppExternalFilesRequest {
            installation_id: inst.into(),
            session_id: None,
            gesture: AppFileGestureKind::Drop,
            files: vec![AppExternalFileInput {
                name: "secret.txt".into(),
                contents_base64: STANDARD.encode(b"must not persist"),
                mime_type: Some("text/plain".into()),
            }],
        })
    };

    // Missing `user_selected` capability must fail closed with Conflict and write 0 grants.
    let no_cap_req = make_drop("docs-no-user-selected");
    let no_cap_cmd = KernelCommand::from_local_request("cmd-no-cap", None, None, &no_cap_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&no_cap_cmd, &no_cap_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Conflict,
        })
    );
    let persisted_no_cap: i64 = rusqlite::Connection::open(store.path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM app_file_grants WHERE installation_id = 'docs-no-user-selected'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        persisted_no_cap, 0,
        "rejected drop must persist 0 file grants"
    );

    // Revoke publisher trust for `docs-revoked-pub`; admission must fail closed with Conflict.
    store
        .mutate_app_publisher(
            &owner,
            AppPublisherMutation::Revoke {
                publisher_id: publisher.publisher_id,
                key_id: publisher.key_id,
                expected_revision: 1,
                decision: TrustDecision {
                    decision_id: "revoke-open-external".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 50,
            },
        )
        .unwrap();
    let revoked_req = make_drop("docs-revoked-pub");
    let revoked_cmd =
        KernelCommand::from_local_request("cmd-revoked-pub", None, None, &revoked_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&revoked_cmd, &revoked_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Conflict,
        })
    );
    let persisted_revoked: i64 = rusqlite::Connection::open(store.path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM app_file_grants WHERE installation_id = 'docs-revoked-pub'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        persisted_revoked, 0,
        "publisher-revoked drop must persist 0 file grants"
    );
}

#[tokio::test]
async fn app_folder_grants_lifecycle_and_registered_card_through_kernel_control_path() {
    use crate::local::{
        AppFolderAccessMode, AppFolderGrantStatus, AppFolderRequestPresentation,
        AppRequestErrorCode, DeclineAppFolderRequest, GrantAppFolderRequest,
        ListAppFolderGrantsRequest, LocalDaemonRequest, LocalDaemonResponse,
        RevokeAppFolderGrantRequest,
    };
    use crate::runtime::app_file_grant_broker::AppFolderGrantBroker;
    use crate::runtime::command::{KernelCommand, KernelCommandSource};
    use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};

    let worktree = crate::test_support::TestWorktree::new("folder-grants-control");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    seed_active_app_installation(&store, &owner, "docs-inst-id");

    let notes_dir = worktree.path().join("Notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(notes_dir.join("readme.md"), b"hello folder").unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let folder_broker = AppFolderGrantBroker::new(
        store.clone(),
        runtime.app_control().folder_grants().clone(),
        owner.clone(),
        "docs-inst-id".into(),
        1,
        Arc::new(tokio::sync::Semaphore::new(4)),
        true,
    );
    let make_req = |id: &str, method: &str, params: serde_json::Value| {
        let (_signal, cancellation) = BrokerCancellation::fixture();
        BrokerRequest {
            id: id.into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            cancellation,
            callers: Vec::new(),
            open_calls: Vec::new(),
        }
    };

    // 1. Production App broker `host.pick_folder` creates a durable pending request;
    //    `app_folder_request_pass` admits the kernel-owned card using the App's display_name ("Docs")
    //    rather than raw `installation_id`.
    let pick_reply = folder_broker
        .dispatch(make_req(
            "req-1",
            "host.pick_folder",
            serde_json::json!({
                "reason": "Read and edit your notes",
                "mode": "read_write"
            }),
        ))
        .await
        .expect("host.pick_folder succeeds for active installation");
    let op_1 = pick_reply["operationId"]
        .as_str()
        .expect("operationId")
        .to_string();
    assert_eq!(pick_reply["state"], "pending");

    runtime.app_folder_request_pass().await;

    let card_id_1 = format!("app_folder_request_{op_1}");
    {
        let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
        let card = snapshot
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == card_id_1)
            .expect("folder request card must be admitted into session");
        assert_eq!(card.card_type(), "card_action");
        assert_eq!(card.title(), Some("Docs asks for a folder"));
        assert_eq!(
            card.kernel_operation_id(),
            Some(format!("folder_grant:{op_1}").as_str())
        );
        assert_eq!(card.installation_id(), Some("docs-inst-id"));
        assert!(
            card.message().contains("Docs"),
            "card copy must display App display_name, got: {}",
            card.message()
        );
        assert!(
            !card.message().contains("docs-inst-id"),
            "card copy must not show raw installation_id, got: {}",
            card.message()
        );
        assert_eq!(
            card.folder_request(),
            Some(&AppFolderRequestPresentation {
                operation_id: op_1.clone(),
                installation_id: "docs-inst-id".into(),
                path: None,
                mode: AppFolderAccessMode::ReadWrite,
            })
        );
        assert!(card.choices().iter().any(|choice| choice.id() == "decline"));
        assert_eq!(
            card.custom_choice().map(|custom| custom.id()),
            Some("approve_folder")
        );
    }

    // 2. ListAppFolderGrants reports 0 active grants and 1 pending request.
    let list_req = LocalDaemonRequest::ListAppFolderGrants(ListAppFolderGrantsRequest {
        installation_id: "docs-inst-id".into(),
    });
    let list_cmd = KernelCommand::from_local_request("cmd-list-1", None, None, &list_req);
    let listed = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list handled");
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants,
        pending_requests,
        ..
    } = listed
    else {
        panic!("expected AppFolderGrantsListed, got {listed:?}");
    };
    assert!(grants.is_empty());
    assert_eq!(pending_requests.len(), 1);
    assert_eq!(pending_requests[0].operation_id, op_1);

    // 3. Answering `approve_folder` on the card with a relative path MUST NOT fail silently:
    //    it re-presents the card with an actionable error message explaining what to fix.
    runtime
        .owned
        .resolve_runtime_interaction(
            &session_id,
            &card_id_1,
            "approve_folder",
            Some("relative/not-allowed"),
            Some(&owner),
            false,
        )
        .expect("owner answer accepted");

    let mut reprompt_message = None;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
        if let Some(card) = snapshot
            .active_interactions()
            .iter()
            .find(|i| i.id() == card_id_1)
        {
            if card.message().contains("absolute") {
                reprompt_message = Some(card.message().to_string());
                break;
            }
        }
    }
    assert!(
        reprompt_message.is_some(),
        "invalid folder path must re-present the card with an actionable error reason"
    );

    // 4. Answering the re-presented card with a valid absolute folder path grants it,
    //    persists a pinned grant in FolderGrantStore, and updates `host.pick_folder_status`.
    runtime
        .owned
        .resolve_runtime_interaction(
            &session_id,
            &card_id_1,
            "approve_folder",
            Some(&notes_dir.to_string_lossy()),
            Some(&owner),
            false,
        )
        .expect("owner valid path answer accepted");

    let mut granted_id = None;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        let status_reply = folder_broker
            .dispatch(make_req(
                "status-1",
                "host.pick_folder_status",
                serde_json::json!({ "operationId": op_1 }),
            ))
            .await
            .expect("host.pick_folder_status");
        if status_reply["state"] == "granted" {
            granted_id = status_reply["grantId"].as_str().map(str::to_owned);
            break;
        }
    }
    let grant_id = granted_id.expect("host.pick_folder_status must report granted with grantId");

    // Card closed once granted.
    let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
    assert!(
        !snapshot
            .active_interactions()
            .iter()
            .any(|i| i.id() == card_id_1),
        "folder-request card must close once granted"
    );

    // ListAppFolderGrants returns redacted leaf label/display_path (zero raw host path).
    let listed_granted = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list after grant");
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants: grants_now,
        pending_requests: pending_now,
        ..
    } = listed_granted
    else {
        panic!("expected AppFolderGrantsListed, got {listed_granted:?}");
    };
    assert!(pending_now.is_empty());
    assert_eq!(grants_now.len(), 1);
    assert_eq!(grants_now[0].grant_id, grant_id);
    assert_eq!(grants_now[0].label, "Notes");
    assert_eq!(grants_now[0].display_path, "Notes");
    assert!(!grants_now[0].display_path.contains('/'));
    assert_eq!(grants_now[0].access_mode, AppFolderAccessMode::ReadWrite);
    assert_eq!(grants_now[0].status, AppFolderGrantStatus::Active);
    assert!(grants_now[0].pinned_identity_valid);

    // Broker reads through the real pinned folder grant.
    let fg_store = runtime
        .app_control()
        .folder_grants()
        .store_for_test()
        .unwrap();
    let content = fg_store
        .read_file(&owner, "docs-inst-id", &grant_id, "readme.md")
        .expect("pinned folder grant must be readable");
    assert_eq!(content, b"hello folder");

    // 4b. Direct GrantAppFolderRequest with `operation_id` grants a second folder, returns
    //     redacted `AppFolderGranted` fields (no host `/` path), and closes its open card.
    let archive_dir = worktree.path().join("Archive");
    std::fs::create_dir_all(&archive_dir).unwrap();
    std::fs::write(archive_dir.join("log.txt"), b"archived").unwrap();
    let pick_direct = folder_broker
        .dispatch(make_req(
            "req-direct",
            "host.pick_folder",
            serde_json::json!({ "reason": "Read archive", "mode": "read_only" }),
        ))
        .await
        .expect("direct host.pick_folder");
    let op_direct = pick_direct["operationId"]
        .as_str()
        .expect("op_direct")
        .to_string();
    runtime.app_folder_request_pass().await;

    let grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "docs-inst-id".into(),
        operation_id: Some(op_direct.clone()),
        path: archive_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_cmd = KernelCommand::from_local_request("cmd-grant-direct", None, None, &grant_req);
    let granted_direct = runtime
        .execute_app_control_request(&grant_cmd, &grant_req)
        .await
        .expect("direct grant handled");
    let LocalDaemonResponse::AppFolderGranted {
        installation_id: granted_inst,
        operation_id: granted_op,
        grant: direct_grant,
    } = granted_direct
    else {
        panic!("expected AppFolderGranted, got {granted_direct:?}");
    };
    assert_eq!(granted_inst, "docs-inst-id");
    assert_eq!(granted_op.as_deref(), Some(op_direct.as_str()));
    assert_eq!(direct_grant.label, "Archive");
    assert_eq!(direct_grant.display_path, "Archive");
    assert!(!direct_grant.display_path.contains('/'));
    assert_eq!(direct_grant.access_mode, AppFolderAccessMode::ReadOnly);
    assert_eq!(direct_grant.status, AppFolderGrantStatus::Active);
    assert!(direct_grant.pinned_identity_valid);
    assert!(
        !runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|i| i.id() == format!("app_folder_request_{op_direct}")),
        "direct GrantAppFolder must close the open folder-request card"
    );
    assert_eq!(
        fg_store
            .read_file(&owner, "docs-inst-id", &direct_grant.grant_id, "log.txt")
            .expect("direct granted folder must be readable"),
        b"archived"
    );

    // 5. DeclineAppFolderRequest declines a second broker-created request and closes its card.
    let pick_reply_2 = folder_broker
        .dispatch(make_req(
            "req-2",
            "host.pick_folder",
            serde_json::json!({ "reason": "Read backups", "mode": "read_only" }),
        ))
        .await
        .expect("second host.pick_folder");
    let op_2 = pick_reply_2["operationId"]
        .as_str()
        .expect("op_2")
        .to_string();
    runtime.app_folder_request_pass().await;

    let decline_req = LocalDaemonRequest::DeclineAppFolderRequest(DeclineAppFolderRequest {
        installation_id: "docs-inst-id".into(),
        operation_id: op_2.clone(),
    });
    let decline_cmd = KernelCommand::from_local_request("cmd-decline-1", None, None, &decline_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&decline_cmd, &decline_req)
            .await,
        Some(LocalDaemonResponse::AppFolderRequestDeclined {
            installation_id: "docs-inst-id".into(),
            operation_id: op_2.clone(),
        })
    );
    let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
    assert!(
        !snapshot
            .active_interactions()
            .iter()
            .any(|i| i.id() == format!("app_folder_request_{op_2}")),
        "folder-request card must close once declined"
    );
    let status_2 = folder_broker
        .dispatch(make_req(
            "status-2",
            "host.pick_folder_status",
            serde_json::json!({ "operationId": op_2 }),
        ))
        .await
        .expect("status after decline");
    assert_eq!(status_2["state"], "declined");

    // 6. RevokeAppFolderGrant revokes the active grant and immediately fences broker access.
    let revoke_req = LocalDaemonRequest::RevokeAppFolderGrant(RevokeAppFolderGrantRequest {
        installation_id: "docs-inst-id".into(),
        grant_id: grant_id.clone(),
    });
    let revoke_cmd = KernelCommand::from_local_request("cmd-revoke-1", None, None, &revoke_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&revoke_cmd, &revoke_req)
            .await,
        Some(LocalDaemonResponse::AppFolderGrantRevoked {
            installation_id: "docs-inst-id".into(),
            grant_id: grant_id.clone(),
        })
    );
    assert!(
        fg_store
            .read_file(&owner, "docs-inst-id", &grant_id, "readme.md")
            .is_err(),
        "revoked folder grant must refuse subsequent broker reads"
    );

    let listed_after = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list after revoke");
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants: grants_after,
        pending_requests: pending_after,
        ..
    } = listed_after
    else {
        panic!("expected AppFolderGrantsListed, got {listed_after:?}");
    };
    assert!(pending_after.is_empty());
    assert_eq!(grants_after.len(), 2);
    let revoked_summary = grants_after
        .iter()
        .find(|g| g.grant_id == grant_id)
        .expect("revoked grant listed");
    assert_eq!(revoked_summary.status, AppFolderGrantStatus::Revoked);
    assert!(!revoked_summary.pinned_identity_valid);
    let direct_summary = grants_after
        .iter()
        .find(|g| g.grant_id == direct_grant.grant_id)
        .expect("direct grant still listed");
    assert_eq!(direct_summary.status, AppFolderGrantStatus::Active);
    assert!(direct_summary.pinned_identity_valid);

    // 7. Non-owner caller cannot list or mutate owner's folder grants.
    let mut non_owner_cmd = KernelCommand::from_local_request_with_source(
        "cmd-non-owner-folder",
        KernelCommandSource::RelayClient,
        None,
        None,
        &list_req,
    );
    non_owner_cmd.caller.user_id = Some("mallory".into());
    assert_eq!(
        runtime
            .execute_app_control_request(&non_owner_cmd, &list_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::NotFound,
        })
    );
}

#[tokio::test]
async fn uninstall_app_propagates_folder_revocation_failure_and_closes_open_folder_cards() {
    use crate::local::{
        AppRequestErrorCode, LocalDaemonRequest, LocalDaemonResponse, UninstallAppRequest,
    };
    use crate::runtime::app_file_grant_broker::AppFolderGrantBroker;
    use crate::runtime::command::KernelCommand;
    use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};

    let worktree = crate::test_support::TestWorktree::new("folder-grants-uninstall");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    seed_active_app_installation(&store, &owner, "docs-a");
    seed_active_app_installation(&store, &owner, "docs-b");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let make_broker = |inst: &str| {
        AppFolderGrantBroker::new(
            store.clone(),
            runtime.app_control().folder_grants().clone(),
            owner.clone(),
            inst.into(),
            1,
            Arc::new(tokio::sync::Semaphore::new(4)),
            true,
        )
    };
    let make_req = |id: &str, method: &str, params: serde_json::Value| {
        let (_signal, cancellation) = BrokerCancellation::fixture();
        BrokerRequest {
            id: id.into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            cancellation,
            callers: Vec::new(),
            open_calls: Vec::new(),
        }
    };

    // 1. Uninstall failure propagation: when folder-grant revocation fails, UninstallApp
    //    MUST return StorageUnavailable instead of reporting silent uninstall success.
    let op_a = make_broker("docs-a")
        .dispatch(make_req(
            "req-a",
            "host.pick_folder",
            serde_json::json!({ "reason": "Access project", "mode": "read_only" }),
        ))
        .await
        .unwrap()["operationId"]
        .as_str()
        .unwrap()
        .to_string();
    runtime.app_folder_request_pass().await;

    runtime
        .app_control()
        .folder_grants()
        .set_fail_revoke_for_tests(true);
    let uninstall_a = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "docs-a".into(),
        expected_generation: "1".into(),
        delete_data: false,
    });
    let cmd_a = KernelCommand::from_local_request("cmd-uninstall-a", None, None, &uninstall_a);
    assert_eq!(
        runtime
            .execute_app_control_request(&cmd_a, &uninstall_a)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::StorageUnavailable,
        })
    );
    runtime
        .app_control()
        .folder_grants()
        .set_fail_revoke_for_tests(false);

    // 2. Answering `approve_folder` on a card whose installation is now uninstalled MUST refuse
    //    to grant and instead decline the request cleanly.
    let notes_dir = worktree.path().join("Notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    runtime
        .owned
        .resolve_runtime_interaction(
            &session_id,
            &format!("app_folder_request_{op_a}"),
            "approve_folder",
            Some(&notes_dir.to_string_lossy()),
            Some(&owner),
            false,
        )
        .expect("card answer delivered");
    let mut declined_after_uninstall = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        if let Ok(Some(status)) = runtime
            .app_control()
            .folder_grants()
            .request_status(&owner, "docs-a", &op_a)
        {
            if status.state == "declined" && status.grant_id.is_none() {
                declined_after_uninstall = true;
                break;
            }
        }
    }
    assert!(
        declined_after_uninstall,
        "approving a card after installation uninstall must decline instead of granting"
    );

    // 3. Normal UninstallApp revokes folder grants AND immediately dismisses open folder cards.
    let op_b = make_broker("docs-b")
        .dispatch(make_req(
            "req-b",
            "host.pick_folder",
            serde_json::json!({ "reason": "Access notes", "mode": "read_only" }),
        ))
        .await
        .unwrap()["operationId"]
        .as_str()
        .unwrap()
        .to_string();
    runtime.app_folder_request_pass().await;
    let card_id_b = format!("app_folder_request_{op_b}");
    assert!(
        runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|i| i.id() == card_id_b),
        "card must be open before uninstall"
    );

    let uninstall_b = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "docs-b".into(),
        expected_generation: "1".into(),
        delete_data: false,
    });
    let cmd_b = KernelCommand::from_local_request("cmd-uninstall-b", None, None, &uninstall_b);
    assert!(matches!(
        runtime
            .execute_app_control_request(&cmd_b, &uninstall_b)
            .await,
        Some(LocalDaemonResponse::AppInstallation { installation })
            if installation.active_release.is_none()
    ));
    assert!(
        !runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|i| i.id() == card_id_b),
        "UninstallApp must dismiss open folder-request cards immediately"
    );
}

#[tokio::test]
async fn user_folder_capability_enforced_in_broker_grant_and_upgrade_revocation() {
    use crate::local::{
        AppFolderAccessMode, AppFolderGrantStatus, AppRequestErrorCode, GrantAppFolderRequest,
        ListAppFolderGrantsRequest, LocalDaemonRequest, LocalDaemonResponse,
    };
    use crate::runtime::app_backend_broker;
    use crate::runtime::app_http::{FixtureVault, HttpContext, HttpLimits};
    use crate::runtime::command::KernelCommand;
    use chariox_app_package::{verify_app, Capabilities, ExternalFileAccess, VerificationPolicy};
    use chariox_app_runtime::installation::activation::{
        approval_requirement, ApprovalRequirement, AuthoritySet,
    };
    use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
    use chariox_app_runtime::worker_process::test_fixture::{Fixture as NativeFixture, Mode};
    use tokio::sync::Semaphore;

    let worktree = crate::test_support::TestWorktree::new("user-folder-capability");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();

    let (bytes_files_only, pub_key) = install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "only-files",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserSelected],
    );
    let (bytes_folder_only, _) = install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "folder-app",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserFolder],
    );

    let notes_dir = worktree.path().join("Notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(notes_dir.join("doc.txt"), b"folder content").unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let native = Arc::new(
        tokio::task::spawn_blocking(NativeFixture::compile)
            .await
            .unwrap()
            .unwrap(),
    );
    let handle = tokio::runtime::Handle::current();

    let mut _signals = Vec::new();
    let mut make_req = |id: &str, method: &str, params: serde_json::Value| {
        let (signal, cancellation) = BrokerCancellation::fixture();
        _signals.push(signal);
        BrokerRequest {
            id: id.into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            cancellation,
            callers: Vec::new(),
            open_calls: Vec::new(),
        }
    };

    let build_broker = |inst_id: &str, bytes: &[u8]| {
        let package = verify_app(
            bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![pub_key.clone()],
            ),
        )
        .unwrap();
        let catalog = store.active_app_event_catalog(&owner, inst_id).unwrap();
        let (process, observed) = native
            .spawn_for_generation_blocking(
                Mode::Ready,
                &package,
                catalog.installation_id(),
                catalog.generation(),
            )
            .unwrap();
        let delegate = app_backend_broker::broker(
            store.clone(),
            owner.clone(),
            catalog,
            Arc::new(Semaphore::new(8)),
            &process,
            &package,
            HttpContext {
                limits: Arc::new(HttpLimits::default()),
                runtime: handle.clone(),
                vault: Arc::new(FixtureVault(None)),
            },
            Default::default(),
            Default::default(),
            runtime.app_control().folder_grants().clone(),
        )
        .unwrap();
        (delegate, process, observed)
    };

    // (a) App declaring ONLY `externalFiles: ["user_selected"]` is refused `host.pick_folder*`
    //     in the production broker AND refused `GrantAppFolder` on the control plane.
    {
        let (broker_files_only, process, observed) = build_broker("only-files", &bytes_files_only);
        for (method, params) in [
            (
                "host.pick_folder",
                serde_json::json!({ "reason": "No folder cap", "mode": "read_only" }),
            ),
            (
                "host.pick_folder_status",
                serde_json::json!({ "operationId": "folder-pick-missing" }),
            ),
            (
                "host.pick_folder_cancel",
                serde_json::json!({ "operationId": "folder-pick-missing" }),
            ),
        ] {
            let err = broker_files_only
                .handle(make_req("req-deny", method, params))
                .await
                .unwrap_err();
            assert_eq!(err.code, "CAPABILITY_REQUIRED", "method {method}");
        }
        drop(process);
        assert!(observed.was_reaped());
    }
    let denied_grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "only-files".into(),
        operation_id: None,
        path: notes_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let denied_grant_cmd =
        KernelCommand::from_local_request("cmd-deny-grant", None, None, &denied_grant_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&denied_grant_cmd, &denied_grant_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Conflict,
        })
    );

    // (b) App declaring `externalFiles: ["user_folder"]` succeeds on `host.pick_folder` +
    //     `GrantAppFolder`, while `host.pick_file` is refused (`CAPABILITY_REQUIRED`).
    let (grant_id, op_pending) = {
        let (broker_folder, process, observed) = build_broker("folder-app", &bytes_folder_only);

        let err_pick_file = broker_folder
            .handle(make_req(
                "req-no-file",
                "host.pick_file",
                serde_json::json!({}),
            ))
            .await
            .unwrap_err();
        assert_eq!(err_pick_file.code, "CAPABILITY_REQUIRED");

        let pick_1 = broker_folder
            .handle(make_req(
                "req-folder-1",
                "host.pick_folder",
                serde_json::json!({ "reason": "Read notes", "mode": "read_only" }),
            ))
            .await
            .expect("user_folder App can call host.pick_folder");
        let op_1 = pick_1["operationId"].as_str().unwrap().to_string();
        assert_eq!(pick_1["state"], "pending");

        let grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
            installation_id: "folder-app".into(),
            operation_id: Some(op_1),
            path: notes_dir.to_string_lossy().into_owned(),
            mode: AppFolderAccessMode::ReadOnly,
        });
        let grant_cmd =
            KernelCommand::from_local_request("cmd-grant-folder", None, None, &grant_req);
        let LocalDaemonResponse::AppFolderGranted { grant, .. } = runtime
            .execute_app_control_request(&grant_cmd, &grant_req)
            .await
            .expect("grant handled")
        else {
            panic!("expected AppFolderGranted");
        };

        // Create a second pending folder request and surface its card BEFORE upgrade.
        let pick_2 = broker_folder
            .handle(make_req(
                "req-folder-2",
                "host.pick_folder",
                serde_json::json!({ "reason": "Second folder", "mode": "read_write" }),
            ))
            .await
            .expect("second host.pick_folder");
        let op_2 = pick_2["operationId"].as_str().unwrap().to_string();
        runtime.app_folder_request_pass().await;
        assert!(
            runtime
                .owned
                .session_snapshot(&session_id)
                .unwrap()
                .active_interactions()
                .iter()
                .any(|i| i.id() == format!("app_folder_request_{op_2}")),
            "pending folder card must be open before upgrade"
        );

        drop(process);
        assert!(observed.was_reaped());
        (grant.grant_id, op_2)
    };

    let fg_store = runtime
        .app_control()
        .folder_grants()
        .store_for_test()
        .unwrap();
    assert_eq!(
        fg_store
            .read_file(&owner, "folder-app", &grant_id, "doc.txt")
            .expect("folder grant works while user_folder is declared"),
        b"folder content"
    );

    // (c) Adding `user_folder` on upgrade requires owner approval (`files:user_folder`).
    let auth_files_only = AuthoritySet::of(
        &Capabilities {
            external_files: vec![ExternalFileAccess::UserSelected],
            ..Capabilities::default()
        },
        &[],
    );
    let auth_with_folder = AuthoritySet::of(
        &Capabilities {
            external_files: vec![
                ExternalFileAccess::UserSelected,
                ExternalFileAccess::UserFolder,
            ],
            ..Capabilities::default()
        },
        &[],
    );
    assert_eq!(
        approval_requirement(Some(&auth_files_only), &auth_with_folder),
        ApprovalRequirement::Prompt {
            added: vec!["files:user_folder".into()],
        }
    );

    // (d) Upgrading `folder-app` to v2 removing `user_folder` revokes active folder grants,
    //     declines pending folder requests, closes open cards, and refuses new grants!
    install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "folder-app",
        "2.0.0",
        Some(1),
        vec![ExternalFileAccess::UserSelected],
    );
    runtime.app_folder_request_pass().await;

    assert!(
        fg_store
            .read_file(&owner, "folder-app", &grant_id, "doc.txt")
            .is_err(),
        "active folder grant must be revoked after upgrade drops user_folder"
    );
    let pending_status = runtime
        .app_control()
        .folder_grants()
        .request_status(&owner, "folder-app", &op_pending)
        .unwrap()
        .expect("request record exists");
    assert_eq!(pending_status.state, "declined");
    assert!(
        !runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|i| i.id() == format!("app_folder_request_{op_pending}")),
        "open folder request card must close after upgrade drops user_folder"
    );

    let list_req = LocalDaemonRequest::ListAppFolderGrants(ListAppFolderGrantsRequest {
        installation_id: "folder-app".into(),
    });
    let list_cmd = KernelCommand::from_local_request("cmd-list-post-upg", None, None, &list_req);
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants,
        pending_requests,
        ..
    } = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list handled")
    else {
        panic!("expected AppFolderGrantsListed");
    };
    assert!(pending_requests.is_empty());
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].status, AppFolderGrantStatus::Revoked);

    let grant_after_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "folder-app".into(),
        operation_id: None,
        path: notes_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_after_cmd =
        KernelCommand::from_local_request("cmd-grant-post-upg", None, None, &grant_after_req);
    assert_eq!(
        runtime
            .execute_app_control_request(&grant_after_cmd, &grant_after_req)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::Conflict,
        })
    );
}

#[tokio::test]
async fn app_folder_request_pass_caches_verified_digest_and_preserves_grants_on_read_or_trust_errors(
) {
    use crate::durable_state::app_publishers::AppPublisherMutation;
    use crate::local::{
        AppFolderAccessMode, GrantAppFolderRequest, LocalDaemonRequest, LocalDaemonResponse,
    };
    use crate::runtime::command::KernelCommand;
    use chariox_app_package::ExternalFileAccess;
    use chariox_app_runtime::publisher_trust::TrustDecision;

    let worktree = crate::test_support::TestWorktree::new("folder-cap-cache-and-preservation");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    let (_, publisher) = install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "folder-cache-app",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserFolder],
    );
    install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "folder-untrusted-app",
        "1.0.0",
        None,
        vec![ExternalFileAccess::UserFolder],
    );

    let notes_dir = worktree.path().join("Notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(notes_dir.join("doc.txt"), b"folder content").unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let folder_grants = runtime.app_control().folder_grants().clone();

    // Grant folder on `folder-cache-app` (verifies once and populates digest cache) + queue a pending request.
    let grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "folder-cache-app".into(),
        operation_id: None,
        path: notes_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_cmd = KernelCommand::from_local_request("cmd-grant-cache", None, None, &grant_req);
    let LocalDaemonResponse::AppFolderGranted { grant, .. } = runtime
        .execute_app_control_request(&grant_cmd, &grant_req)
        .await
        .expect("grant handled")
    else {
        panic!("expected AppFolderGranted");
    };
    let op_pending = "folder-pick-cache-pending";
    folder_grants
        .create_pending_request(
            &owner,
            "folder-cache-app",
            op_pending,
            "Keep pending during cache hits and read errors",
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();

    let verify_count_after_grant = folder_grants.capability_verify_count_for_tests();
    assert_eq!(verify_count_after_grant, 1);

    // 1. Repeated `app_folder_request_pass` hits the digest cache without re-verifying the archive.
    for _ in 0..3 {
        runtime.app_folder_request_pass().await;
    }
    assert_eq!(
        folder_grants.capability_verify_count_for_tests(),
        verify_count_after_grant,
        "repeated validation passes with unchanged digest must hit cache and skip archive verification"
    );
    let fg_store = folder_grants.store_for_test().unwrap();
    assert_eq!(
        fg_store
            .read_file(&owner, "folder-cache-app", &grant.grant_id, "doc.txt")
            .expect("folder grant remains active after cached passes"),
        b"folder content"
    );
    assert_eq!(
        folder_grants
            .request_status(&owner, "folder-cache-app", op_pending)
            .unwrap()
            .unwrap()
            .state,
        "pending"
    );

    // 2. A failed durable registry read (`active_app_release_identity` returns NotActive on SQLite
    //    error and `get_app_installation` fails with a database error) MUST preserve grants and requests.
    {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute_batch("ALTER TABLE app_installations RENAME TO app_installations_hidden;")
            .unwrap();
    }
    runtime.app_folder_request_pass().await;
    {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute_batch("ALTER TABLE app_installations_hidden RENAME TO app_installations;")
            .unwrap();
    }
    assert_eq!(
        fg_store
            .read_file(&owner, "folder-cache-app", &grant.grant_id, "doc.txt")
            .expect("transient registry read error must preserve active folder grant"),
        b"folder content"
    );
    assert_eq!(
        folder_grants
            .request_status(&owner, "folder-cache-app", op_pending)
            .unwrap()
            .unwrap()
            .state,
        "pending"
    );

    // 3. Upgrading `folder-cache-app` to a new digest that drops `user_folder` invalidates the
    //    digest cache, re-verifies once, and revokes active grants + declines pending requests.
    install_or_upgrade_signed_docs_app(
        &store,
        &owner,
        "folder-cache-app",
        "2.0.0",
        Some(1),
        vec![ExternalFileAccess::UserSelected],
    );
    runtime.app_folder_request_pass().await;
    assert_eq!(
        folder_grants.capability_verify_count_for_tests(),
        verify_count_after_grant + 1,
        "digest change on upgrade must invalidate cache and verify the new archive once"
    );
    assert!(
        fg_store
            .read_file(&owner, "folder-cache-app", &grant.grant_id, "doc.txt")
            .is_err(),
        "upgrade dropping user_folder must revoke active folder grant"
    );
    assert_eq!(
        folder_grants
            .request_status(&owner, "folder-cache-app", op_pending)
            .unwrap()
            .unwrap()
            .state,
        "declined"
    );

    // 4. Publisher revocation without uninstall (cold cache -> `ActiveReleaseError::Untrusted`
    //    while `get_app_installation` still has `active.is_some()`) MUST preserve existing grants
    //    and pending requests instead of permanently revoking them.
    let grant_u_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "folder-untrusted-app".into(),
        operation_id: None,
        path: notes_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_u_cmd =
        KernelCommand::from_local_request("cmd-grant-untrusted", None, None, &grant_u_req);
    let LocalDaemonResponse::AppFolderGranted { grant: grant_u, .. } = runtime
        .execute_app_control_request(&grant_u_cmd, &grant_u_req)
        .await
        .expect("grant handled")
    else {
        panic!("expected AppFolderGranted");
    };
    let op_untrusted_pending = "folder-pick-untrusted-pending";
    folder_grants
        .create_pending_request(
            &owner,
            "folder-untrusted-app",
            op_untrusted_pending,
            "Keep pending on publisher revoke without uninstall",
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    folder_grants.clear_cached_user_folder_capability(&owner, "folder-untrusted-app");
    store
        .mutate_app_publisher(
            &owner,
            AppPublisherMutation::Revoke {
                publisher_id: publisher.publisher_id,
                key_id: publisher.key_id,
                expected_revision: 1,
                decision: TrustDecision {
                    decision_id: "revoke-folder-trust".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 50,
            },
        )
        .unwrap();
    let count_before_untrusted = folder_grants.capability_verify_count_for_tests();
    runtime.app_folder_request_pass().await;
    assert!(
        folder_grants.capability_verify_count_for_tests() > count_before_untrusted,
        "cold cache pass must attempt verification and observe Untrusted"
    );
    assert_eq!(
        fg_store
            .read_file(&owner, "folder-untrusted-app", &grant_u.grant_id, "doc.txt")
            .expect("publisher revoke without uninstall must not permanently revoke folder grant"),
        b"folder content"
    );
    assert_eq!(
        folder_grants
            .request_status(&owner, "folder-untrusted-app", op_untrusted_pending)
            .unwrap()
            .unwrap()
            .state,
        "pending"
    );
}

#[tokio::test]
async fn app_folder_grants_survive_cloud_enrollment_and_reconciliation() {
    use crate::local::{
        AppFolderAccessMode, AppFolderGrantStatus, ListAppFolderGrantsRequest, LocalDaemonRequest,
        LocalDaemonResponse,
    };
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    use crate::runtime::router::CommandRouter;

    let worktree = crate::test_support::TestWorktree::new("folder-grants-enroll");
    let mut config = crate::config::DaemonConfig::for_tests();
    let music_dir = worktree.path().join("Music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::write(music_dir.join("song.mp3"), b"enrolled-track-bytes").unwrap();

    // 1. Local owner installs an App with `user_folder`, grants a folder, and has a pending pick.
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let local_owner = session.owner_user_id().to_owned();
    assert_eq!(local_owner, crate::session::DEFAULT_LOCAL_USER_ID);
    let store = app.durable_state_store();
    seed_active_app_installation(&store, &local_owner, "music-inst-id");

    let app_arc = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app_arc), 4);
    let runtime = router.runtime_state();
    let folder_grants = runtime.app_control().folder_grants().clone();

    let grant = folder_grants
        .grant_folder(
            &local_owner,
            "music-inst-id",
            None,
            &music_dir.to_string_lossy(),
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    assert_eq!(grant.status, AppFolderGrantStatus::Active);

    let pending_op = "folder-pick-enroll-2119";
    folder_grants
        .create_pending_request(
            &local_owner,
            "music-inst-id",
            pending_op,
            "Choose another folder",
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();

    // 2. Link the machine to a Cloud account while the kernel is running.
    let cloud_owner = "cloud-owner-2119";
    {
        let mut guard = app_arc.lock().await;
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: cloud_owner.into(),
            realm_id: "realm".into(),
            kernel_id: Some(guard.config.daemon_id.clone()),
            ..Default::default()
        });
        guard.config.cloud_relay = config.cloud_relay.clone();
        guard.enroll_existing_local_state().unwrap();
        // Second pass must be idempotent.
        guard.enroll_existing_local_state().unwrap();
    }

    // 3. The periodic folder reconciliation pass MUST preserve the grant and pending request
    //    under the enrolled person rather than revoking them as orphaned `local` rows.
    runtime.app_folder_request_pass().await;

    let fg_store = folder_grants.store_for_test().unwrap();
    assert_eq!(
        fg_store
            .read_file(cloud_owner, "music-inst-id", &grant.grant_id, "song.mp3")
            .expect("enrolled owner must still read files from the granted folder"),
        b"enrolled-track-bytes"
    );
    assert!(
        fg_store
            .list_records_for_owner(&local_owner)
            .unwrap()
            .is_empty(),
        "local owner must have no leftover folder grants after enrollment"
    );

    let list_req = LocalDaemonRequest::ListAppFolderGrants(ListAppFolderGrantsRequest {
        installation_id: "music-inst-id".into(),
    });
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalIpc);
    caller.user_id = Some(cloud_owner.into());
    let list_cmd = KernelCommand::from_local_request_with_caller(
        "list-enrolled-folder-grants",
        KernelCommandSource::LocalIpc,
        caller,
        None,
        None,
        &list_req,
    );
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants,
        pending_requests,
        ..
    } = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list handled")
    else {
        panic!("expected AppFolderGrantsListed");
    };
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].grant_id, grant.grant_id);
    assert_eq!(grants[0].status, AppFolderGrantStatus::Active);
    assert_eq!(pending_requests.len(), 1);
    assert_eq!(pending_requests[0].operation_id, pending_op);

    // 4. Holding the enrollment revocation guard prevents revocation during the transition window.
    let _guard = folder_grants.pause_revocation_for_enrollment();
    assert_eq!(
        folder_grants.revoke_for_installation(
            cloud_owner,
            "music-inst-id",
            crate::session::unix_epoch_ms(),
        ),
        Err(crate::local::AppRequestErrorCode::StorageUnavailable),
        "revoke_for_installation must defer while owner enrollment holds the revocation guard"
    );
    drop(_guard);
}

#[tokio::test]
async fn open_folder_request_card_approved_after_cloud_enrollment_grants_to_enrolled_owner() {
    use crate::local::{
        AppFolderAccessMode, AppFolderGrantStatus, ListAppFolderGrantsRequest, LocalDaemonRequest,
        LocalDaemonResponse,
    };
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    use crate::runtime::router::CommandRouter;

    let worktree = crate::test_support::TestWorktree::new("folder-card-enroll");
    let config = crate::config::DaemonConfig::for_tests();
    let music_dir = worktree.path().join("Music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::write(music_dir.join("open-card.mp3"), b"open-card-audio").unwrap();

    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let local_owner = session.owner_user_id().to_owned();
    let session_id = session.id().to_owned();
    let store = app.durable_state_store();
    seed_active_app_installation(&store, &local_owner, "music-card-inst");

    let app_arc = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app_arc), 4);
    let runtime = router.runtime_state();
    let folder_grants = runtime.app_control().folder_grants().clone();

    // 1. Open a folder-pick interaction card while signed in locally.
    let op_id = "folder-pick-open-during-enroll";
    folder_grants
        .create_pending_request(
            &local_owner,
            "music-card-inst",
            op_id,
            "Pick your music folder",
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    runtime.app_folder_request_pass().await;

    let card_id = format!("app_folder_request_{op_id}");
    assert!(
        runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|interaction| interaction.id() == card_id),
        "folder request card must be open before linking"
    );

    // 2. Link the machine to a Cloud account while that card is still open.
    let cloud_owner = "cloud-owner-open-card";
    {
        let mut guard = app_arc.lock().await;
        guard.config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: cloud_owner.into(),
            realm_id: "realm".into(),
            kernel_id: Some(guard.config.daemon_id.clone()),
            ..Default::default()
        });
        guard.enroll_existing_local_state().unwrap();
        guard.config_projection_store().update(guard.config.clone());
    }

    // 3. Approve the already-open card as the enrolled owner.
    runtime
        .owned
        .resolve_runtime_interaction(
            &session_id,
            &card_id,
            "approve_folder",
            Some(&music_dir.to_string_lossy()),
            Some(cloud_owner),
            false,
        )
        .expect("enrolled owner answer on already-open card accepted");

    // Wait for the spawned approval handler to commit the grant under `cloud_owner`.
    let mut granted = Vec::new();
    for _ in 0..40 {
        let (grants, pending) = folder_grants
            .list_for_installation(cloud_owner, "music-card-inst")
            .unwrap();
        if !grants.is_empty() && pending.is_empty() {
            granted = grants;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        granted.len(),
        1,
        "approving an already-open folder card after enrollment must grant to the enrolled owner"
    );
    assert_eq!(granted[0].status, AppFolderGrantStatus::Active);

    let fg_store = folder_grants.store_for_test().unwrap();
    assert_eq!(
        fg_store
            .read_file(
                cloud_owner,
                "music-card-inst",
                &granted[0].grant_id,
                "open-card.mp3"
            )
            .expect("enrolled owner can read file from grant approved via pre-enrollment card"),
        b"open-card-audio"
    );

    let list_req = LocalDaemonRequest::ListAppFolderGrants(ListAppFolderGrantsRequest {
        installation_id: "music-card-inst".into(),
    });
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalIpc);
    caller.user_id = Some(cloud_owner.into());
    let list_cmd = KernelCommand::from_local_request_with_caller(
        "list-open-card-grants",
        KernelCommandSource::LocalIpc,
        caller,
        None,
        None,
        &list_req,
    );
    let LocalDaemonResponse::AppFolderGrantsListed {
        grants,
        pending_requests,
        ..
    } = runtime
        .execute_app_control_request(&list_cmd, &list_req)
        .await
        .expect("list handled")
    else {
        panic!("expected AppFolderGrantsListed");
    };
    assert_eq!(grants.len(), 1);
    assert!(pending_requests.is_empty());
}

#[tokio::test]
async fn joined_accounts_preserve_folder_grants_even_when_history_follow_fails() {
    use crate::durable_state::joined_accounts::JoinState;
    use crate::local::{AppFolderAccessMode, AppFolderGrantStatus};
    use crate::runtime::router::CommandRouter;

    let worktree = crate::test_support::TestWorktree::new("folder-grants-join-history-fail");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(
        worktree
            .path()
            .join("kernel/state.db")
            .to_string_lossy()
            .into(),
    );
    let music_dir = worktree.path().join("Music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::write(music_dir.join("joined.mp3"), b"joined-track-bytes").unwrap();

    let old_owner = "old-account-2119";
    let target_owner = "target-account-2119";
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: target_owner.into(),
        realm_id: "realm".into(),
        kernel_id: Some(config.daemon_id.clone()),
        ..Default::default()
    });

    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_owner_user_id(old_owner))
        .unwrap();
    let store = app.durable_state_store();
    seed_active_app_installation(&store, old_owner, "music-join-inst");

    let app_arc = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app_arc), 4);
    let runtime = router.runtime_state();
    let folder_grants = runtime.app_control().folder_grants().clone();

    let grant = folder_grants
        .grant_folder(
            old_owner,
            "music-join-inst",
            None,
            &music_dir.to_string_lossy(),
            AppFolderAccessMode::ReadOnly,
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    assert_eq!(grant.status, AppFolderGrantStatus::Active);

    // Force `history_follows_owners` to fail during `follow_joined_accounts`.
    {
        let guard = app_arc.lock().await;
        let history_db = guard.config.operational_history_path();
        let conn = rusqlite::Connection::open(&history_db).unwrap();
        conn.execute_batch(&format!(
            "UPDATE public_history_build SET complete=1;
             INSERT INTO public_history VALUES(9002119,'ref','{old_owner}','{}','agent',
             'user_prompt','findme','{{\"owner_user_id\":\"{old_owner}\"}}');
             CREATE TRIGGER stop_here BEFORE UPDATE ON public_history
             BEGIN SELECT RAISE(ABORT, 'stopped here'); END",
            session.id()
        ))
        .unwrap();
        let copy = worktree.path().join("join-copy");
        std::fs::create_dir_all(&copy).unwrap();
        guard
            .note_account_join(
                target_owner,
                &[old_owner.to_owned()],
                &std::collections::BTreeMap::new(),
                copy,
            )
            .expect("join order recorded");
        guard
            .finish_account_join()
            .expect("finish_account_join tolerates retryable history failure");
        let latest = guard
            .latest_account_join()
            .unwrap()
            .expect("join order present");
        assert_eq!(
            latest.state,
            JoinState::Moved,
            "history failure must keep the join in Moved state for next-start retry"
        );
    }

    // Even while history follow failed and the join awaits next-start retry, folder grants
    // must ALREADY have moved to `target_owner` so periodic reconciliation never revokes them.
    runtime.app_folder_request_pass().await;

    let fg_store = folder_grants.store_for_test().unwrap();
    assert_eq!(
        fg_store
            .read_file(
                target_owner,
                "music-join-inst",
                &grant.grant_id,
                "joined.mp3"
            )
            .expect("joined target owner must read granted folder even when history follow failed"),
        b"joined-track-bytes"
    );
    assert!(
        fg_store
            .list_records_for_owner(old_owner)
            .unwrap()
            .is_empty(),
        "old joined account must have no leftover folder grants"
    );
}
