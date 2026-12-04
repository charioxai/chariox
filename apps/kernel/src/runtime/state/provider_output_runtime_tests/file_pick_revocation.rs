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

fn seed_active_app_installation(
    store: &crate::durable_state::DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
) {
    use chariox_app_runtime::installation::{
        ActiveGeneration, CapabilityApproval, ReleaseMetadata,
    };
    let active = ActiveGeneration {
        generation: 3,
        release: ReleaseMetadata {
            app_id: "com.example.docs".into(),
            version: "1.0.0".into(),
            publisher_id: "publisher".into(),
            package_digest: format!("sha256:{:064x}", 1),
            schema_version: 1,
            capabilities_digest: format!("sha256:{:064x}", 2),
            catalog_digest: format!("sha256:{:064x}", 3),
            view_digest: format!("sha256:{:064x}", 4),
            display_name: Some("Docs".into()),
            icon: None,
        },
        approval: CapabilityApproval {
            decision_id: "decision-1".into(),
            authority_ref: "authority-1".into(),
        },
    };
    let active_json = serde_json::to_string(&active).unwrap();
    rusqlite::Connection::open(store.path())
        .unwrap()
        .execute(
            "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json) VALUES(?1,'com.example.docs',?2,3,3,?3)",
            rusqlite::params![installation_id, owner, active_json],
        )
        .unwrap();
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
async fn app_folder_grants_lifecycle_and_registered_card_through_kernel_control_path() {
    use crate::local::{
        AppFolderAccessMode, AppFolderGrantStatus, AppFolderRequestPresentation,
        AppRequestErrorCode, DeclineAppFolderRequest, ListAppFolderGrantsRequest,
        LocalDaemonRequest, LocalDaemonResponse, RevokeAppFolderGrantRequest,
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
        3,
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
        assert_eq!(card.title(), Some("Folder access request"));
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
    assert_eq!(grants_after.len(), 1);
    assert_eq!(grants_after[0].status, AppFolderGrantStatus::Revoked);
    assert!(!grants_after[0].pinned_identity_valid);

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
            3,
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
        expected_generation: "3".into(),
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
        expected_generation: "3".into(),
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
