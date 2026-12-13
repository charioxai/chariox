use super::*;
use crate::durable_state::{
    app_installation_staging::AppVerifiedInstallationMutation,
    app_publishers::AppPublisherMutation,
    apps::{AppRegistryMutation, AppRegistryOutcome},
    DurableKernelStateStore,
};
use crate::local::{
    AppFolderAccessMode, GrantAppFolderRequest, LocalDaemonRequest, LocalDaemonResponse,
    RevokeAppFolderGrantRequest,
};
use crate::runtime::app_backend_broker;
use crate::runtime::app_http::{FixtureVault, HttpContext, HttpLimits};
use crate::runtime::command::KernelCommand;
use base64::{engine::general_purpose::STANDARD, Engine};
use chariox_app_package::{
    v2, verify_app, Capabilities, ExternalFileAccess, HarnessAccess, HarnessScope, Limits,
    TrustedPublisher, VerificationPolicy,
};
use chariox_app_runtime::{
    installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
    publisher_trust::TrustDecision,
    release_store::{ReleaseStore, StageBudget},
    worker_peer::{BrokerCancellation, BrokerRequest},
    worker_process::test_fixture::{Fixture as NativeFixture, Mode},
};
use ed25519_dalek::SigningKey;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Semaphore;

fn pack_signed_node_app(
    app_id: &str,
    version: &str,
    capabilities: Capabilities,
) -> (Vec<u8>, TrustedPublisher) {
    let key = SigningKey::from_bytes(&[91; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example.harness".into(),
        key_id: "harness-key".into(),
        public_key: key.verifying_key(),
    };
    let mut manifest: v2::ManifestV2 = serde_json::from_value(serde_json::json!({
        "schema": v2::APP_SCHEMA_V2,
        "appId": app_id,
        "displayName": "Harness Test App",
        "version": version,
        "publisher": {
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Developer"
        },
        "appContractVersion": v2::APP_CONTRACT_VERSION_V2,
        "resourcePolicy": chariox_app_package::RESOURCE_POLICY,
        "brokerContract": v2::BROKER_CONTRACT_1_0,
        "requiredFeatures": ["node-v8"],
        "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
        "build": {
            "language": "javascript",
            "toolchain": "node",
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
                "runtime/index.mjs".into(),
                b"export default { tools: {} };\n".to_vec(),
            ),
            (
                "ui/index.html".into(),
                b"<!doctype html><p>Harness</p>".to_vec(),
            ),
        ]),
        &key,
        &[],
        &Limits::default(),
    )
    .unwrap();
    (bytes, publisher)
}

fn install_signed_node_app(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    app_id: &str,
    capabilities: Capabilities,
) -> (Vec<u8>, TrustedPublisher) {
    let (bytes, publisher) = pack_signed_node_app(app_id, "1.0.0", capabilities);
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
                decision_id: "enroll-harness-test".into(),
                authority_ref: "kernel-test".into(),
            },
            now_ms: 1,
        },
    );
    let trust = store
        .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let AppRegistryOutcome::Update(staged) = store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 2,
            },
        )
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
                        decision_id: format!("approve-{installation_id}"),
                        authority_ref: "kernel-test".into(),
                    },
                },
                now_ms: 3,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::Quiesce {
                token: staged.token.clone(),
                now_ms: 4,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            AppRegistryMutation::MarkPrepared {
                token: staged.token.clone(),
                now_ms: 5,
            },
        )
        .unwrap();
    store
        .mutate_verified_app_installation(
            owner,
            AppVerifiedInstallationMutation::Commit {
                token: staged.token,
                now_ms: 6,
            },
        )
        .unwrap();
    (bytes, publisher)
}

#[tokio::test]
async fn folder_file_broker_operations_enforce_capabilities_paths_identity_and_revocation() {
    let worktree = crate::test_support::TestWorktree::new("folder-file-broker-r933");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    let (bytes_no_cap, pub_key) = install_signed_node_app(
        &store,
        &owner,
        "inst-no-folder",
        "com.example.nofolder",
        Capabilities::default(),
    );
    let (bytes_folder, _) = install_signed_node_app(
        &store,
        &owner,
        "inst-folder",
        "com.example.folderops",
        Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            ..Capabilities::default()
        },
    );

    let ro_dir = worktree.path().join("ReadOnlyFolder");
    let rw_dir = worktree.path().join("ReadWriteFolder");
    let secret_dir = worktree.path().join("HostSecret");
    std::fs::create_dir_all(&ro_dir).unwrap();
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::create_dir_all(&secret_dir).unwrap();
    std::fs::write(ro_dir.join("readme.txt"), b"readonly-notes").unwrap();
    std::fs::write(rw_dir.join("hello.txt"), b"initial-rw").unwrap();
    std::fs::write(secret_dir.join("secret.txt"), b"TOP-SECRET").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(secret_dir.join("secret.txt"), rw_dir.join("escape-link")).unwrap();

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

    // 1. App without user_folder is refused all folders.* methods with CAPABILITY_REQUIRED.
    {
        let (broker_no_cap, process, observed) = build_broker("inst-no-folder", &bytes_no_cap);
        for (method, params) in [
            ("folders.list", serde_json::json!({})),
            (
                "folders.list_dir",
                serde_json::json!({ "grantId": "fg_x", "path": "" }),
            ),
            (
                "folders.read_file",
                serde_json::json!({ "grantId": "fg_x", "path": "a.txt" }),
            ),
            (
                "folders.write_file",
                serde_json::json!({ "grantId": "fg_x", "path": "a.txt", "contentsBase64": STANDARD.encode(b"x") }),
            ),
            (
                "folders.remove_file",
                serde_json::json!({ "grantId": "fg_x", "path": "a.txt" }),
            ),
        ] {
            let err = broker_no_cap
                .handle(make_req("no-cap", method, params))
                .await
                .unwrap_err();
            assert_eq!(err.code, "CAPABILITY_REQUIRED", "method {method}");
        }
        drop(process);
        assert!(observed.was_reaped());
    }

    // 2. Grant RO and RW folders to inst-folder.
    let grant_folder = |path: &std::path::Path, mode: AppFolderAccessMode| {
        let req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
            installation_id: "inst-folder".into(),
            operation_id: None,
            path: path.to_string_lossy().into_owned(),
            mode,
        });
        let cmd = KernelCommand::from_local_request("grant-cmd", None, None, &req);
        (cmd, req)
    };
    let (cmd_ro, req_ro) = grant_folder(&ro_dir, AppFolderAccessMode::ReadOnly);
    let LocalDaemonResponse::AppFolderGranted {
        grant: ro_grant, ..
    } = runtime
        .execute_app_control_request(&cmd_ro, &req_ro)
        .await
        .unwrap()
    else {
        panic!("expected AppFolderGranted for RO");
    };
    let (cmd_rw, req_rw) = grant_folder(&rw_dir, AppFolderAccessMode::ReadWrite);
    let LocalDaemonResponse::AppFolderGranted {
        grant: rw_grant, ..
    } = runtime
        .execute_app_control_request(&cmd_rw, &req_rw)
        .await
        .unwrap()
    else {
        panic!("expected AppFolderGranted for RW");
    };

    let (broker, process, observed) = build_broker("inst-folder", &bytes_folder);
    let worktree_str = worktree.path().to_string_lossy().into_owned();

    // 3. folders.list returns opaque summaries without host paths.
    let listed = broker
        .handle(make_req(
            "list-grants",
            "folders.list",
            serde_json::json!({}),
        ))
        .await
        .expect("folders.list");
    let listed_json = listed.to_string();
    assert!(
        !listed_json.contains(&worktree_str),
        "host path leaked in folders.list: {listed_json}"
    );
    assert_eq!(listed["grants"].as_array().unwrap().len(), 2);

    // 4. folders.list_dir + folders.read_file succeed by fg_ ID.
    let dir_entries = broker
        .handle(make_req(
            "list-dir",
            "folders.list_dir",
            serde_json::json!({ "grantId": rw_grant.grant_id, "path": "" }),
        ))
        .await
        .expect("folders.list_dir");
    assert!(!dir_entries.to_string().contains(&worktree_str));
    let names: Vec<&str> = dir_entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert!(names.contains(&"hello.txt"), "entries={names:?}");

    let read_ro = broker
        .handle(make_req(
            "read-ro",
            "folders.read_file",
            serde_json::json!({ "grantId": ro_grant.grant_id, "path": "readme.txt" }),
        ))
        .await
        .expect("folders.read_file RO");
    assert_eq!(
        STANDARD
            .decode(read_ro["contentsBase64"].as_str().unwrap())
            .unwrap(),
        b"readonly-notes"
    );

    // 5. Write & remove refused on RO grant.
    let err_ro_write = broker
        .handle(make_req(
            "write-ro",
            "folders.write_file",
            serde_json::json!({
                "grantId": ro_grant.grant_id,
                "path": "denied.txt",
                "contentsBase64": STANDARD.encode(b"nope")
            }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_ro_write.code, "READ_ONLY_GRANT");
    assert!(!err_ro_write.message.contains(&worktree_str));

    let err_ro_remove = broker
        .handle(make_req(
            "remove-ro",
            "folders.remove_file",
            serde_json::json!({ "grantId": ro_grant.grant_id, "path": "readme.txt" }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_ro_remove.code, "READ_ONLY_GRANT");

    // 6. Write, read back, and remove succeed on RW grant.
    let write_ok = broker
        .handle(make_req(
            "write-rw",
            "folders.write_file",
            serde_json::json!({
                "grantId": rw_grant.grant_id,
                "path": "sub/created.txt",
                "contentsBase64": STANDARD.encode(b"written-by-app")
            }),
        ))
        .await
        .expect("folders.write_file RW");
    assert_eq!(write_ok["bytesWritten"], 14);
    assert_eq!(
        std::fs::read(rw_dir.join("sub/created.txt")).unwrap(),
        b"written-by-app"
    );

    let read_created = broker
        .handle(make_req(
            "read-created",
            "folders.read_file",
            serde_json::json!({ "grantId": rw_grant.grant_id, "path": "sub/created.txt" }),
        ))
        .await
        .expect("read back written file");
    assert_eq!(
        STANDARD
            .decode(read_created["contentsBase64"].as_str().unwrap())
            .unwrap(),
        b"written-by-app"
    );

    let removed = broker
        .handle(make_req(
            "remove-created",
            "folders.remove_file",
            serde_json::json!({ "grantId": rw_grant.grant_id, "path": "sub/created.txt" }),
        ))
        .await
        .expect("folders.remove_file RW");
    assert_eq!(removed["removed"], true);
    assert!(!rw_dir.join("sub/created.txt").exists());

    // 7. Traversal, absolute path, and symlink are refused without leaking host paths.
    for bad_path in ["../HostSecret/secret.txt", "/etc/passwd"] {
        let err = broker
            .handle(make_req(
                "bad-path",
                "folders.read_file",
                serde_json::json!({ "grantId": rw_grant.grant_id, "path": bad_path }),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.code, "INVALID_PATH", "bad_path={bad_path}");
        assert!(!err.message.contains(&worktree_str));
    }
    #[cfg(unix)]
    {
        let err_symlink = broker
            .handle(make_req(
                "symlink-read",
                "folders.read_file",
                serde_json::json!({ "grantId": rw_grant.grant_id, "path": "escape-link" }),
            ))
            .await
            .unwrap_err();
        assert_eq!(err_symlink.code, "UNSAFE_ENTRY");
        assert!(!err_symlink.message.contains(&worktree_str));
    }

    // 8. Rename-and-replace invalidates pinned identity -> GRANT_IDENTITY_MISMATCH.
    let moved_rw = worktree.path().join("ReadWriteFolder.moved");
    std::fs::rename(&rw_dir, &moved_rw).unwrap();
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::write(rw_dir.join("hello.txt"), b"decoy-contents").unwrap();
    let err_mismatch = broker
        .handle(make_req(
            "after-replace",
            "folders.read_file",
            serde_json::json!({ "grantId": rw_grant.grant_id, "path": "hello.txt" }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_mismatch.code, "GRANT_IDENTITY_MISMATCH");
    assert!(!err_mismatch.message.contains(&worktree_str));

    // 9. Revocation refuses subsequent folder operations with GRANT_REVOKED.
    let revoke_req = LocalDaemonRequest::RevokeAppFolderGrant(RevokeAppFolderGrantRequest {
        installation_id: "inst-folder".into(),
        grant_id: ro_grant.grant_id.clone(),
    });
    let revoke_cmd = KernelCommand::from_local_request("revoke-ro", None, None, &revoke_req);
    assert!(matches!(
        runtime
            .execute_app_control_request(&revoke_cmd, &revoke_req)
            .await,
        Some(LocalDaemonResponse::AppFolderGrantRevoked { .. })
    ));
    let err_revoked = broker
        .handle(make_req(
            "after-revoke",
            "folders.read_file",
            serde_json::json!({ "grantId": ro_grant.grant_id, "path": "readme.txt" }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_revoked.code, "GRANT_REVOKED");

    drop(process);
    assert!(observed.was_reaped());
}

#[cfg(unix)]
#[tokio::test]
async fn harness_broker_enforces_capabilities_scopes_containment_cancel_and_revocation() {
    use std::os::unix::fs::PermissionsExt;

    let worktree = crate::test_support::TestWorktree::new("harness-broker-r933");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    // Create a fake official codex CLI executable in the worktree for deterministic containment testing.
    let bin_dir = worktree.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_codex: PathBuf = bin_dir.join("fake-codex.sh");
    let outside_secret = worktree.path().join("outside-secret.txt");
    std::fs::write(&outside_secret, b"OUTSIDE-HOST-SECRET").unwrap();
    let script = format!(
        "#!/bin/sh\n\
         prompt=\"\"\n\
         for arg in \"$@\"; do prompt=\"$arg\"; done\n\
         if [ \"$prompt\" = \"SLEEP_FOREVER\" ]; then\n\
           echo \"sleeping\" >&2\n\
           sleep 60\n\
           exit 0\n\
         fi\n\
         if [ \"$prompt\" = \"WRITE_AND_PROBE\" ]; then\n\
           echo \"from-harness\" > ./harness-out.txt\n\
           if cat '{}' >/dev/null 2>&1; then\n\
             echo \"LEAKED_OUTSIDE\"\n\
           else\n\
             echo \"OUTSIDE_BLOCKED\"\n\
           fi\n\
           if [ -f ./notes.txt ]; then\n\
             echo \"NOTES=$(cat ./notes.txt)\"\n\
           fi\n\
           exit 0\n\
         fi\n\
         echo \"PROMPT=$prompt\"\n",
        outside_secret.display()
    );
    std::fs::write(&fake_codex, script).unwrap();
    let mut perms = std::fs::metadata(&fake_codex).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_codex, perms).unwrap();

    struct RestoreEnv(Option<std::ffi::OsString>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("CHARIOX_CODEX_BIN", v),
                None => std::env::remove_var("CHARIOX_CODEX_BIN"),
            }
        }
    }
    let _restore = {
        let prev = std::env::var_os("CHARIOX_CODEX_BIN");
        std::env::set_var("CHARIOX_CODEX_BIN", &fake_codex);
        RestoreEnv(prev)
    };

    let (bytes_no_harness, pub_key) = install_signed_node_app(
        &store,
        &owner,
        "inst-no-harness",
        "com.example.noharness",
        Capabilities::default(),
    );
    let (bytes_mode_a, _) = install_signed_node_app(
        &store,
        &owner,
        "inst-mode-a",
        "com.example.modea",
        Capabilities {
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["codex".into()],
            }),
            ..Capabilities::default()
        },
    );
    let (bytes_mode_b, _) = install_signed_node_app(
        &store,
        &owner,
        "inst-mode-b",
        "com.example.modeb",
        Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::ApprovedFolders,
                providers: vec!["codex".into()],
            }),
            ..Capabilities::default()
        },
    );

    let ro_dir = worktree.path().join("ProjectRO");
    let rw_dir = worktree.path().join("ProjectRW");
    std::fs::create_dir_all(&ro_dir).unwrap();
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::write(ro_dir.join("notes.txt"), b"ro-project").unwrap();
    std::fs::write(rw_dir.join("notes.txt"), b"rw-project").unwrap();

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
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(15),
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

    // 1. App without capabilities.harnesses is refused with CAPABILITY_REQUIRED.
    {
        let (broker_none, process, observed) = build_broker("inst-no-harness", &bytes_no_harness);
        let err = broker_none
            .handle(make_req(
                "no-cap",
                "harness.start_run",
                serde_json::json!({ "provider": "codex", "prompt": "hi" }),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.code, "CAPABILITY_REQUIRED");
        drop(process);
        assert!(observed.was_reaped());
    }

    // 2. Mode A (app_data): undeclared provider -> CAPABILITY_REQUIRED; any grantId -> FORBIDDEN_SCOPE;
    //    valid run executes confined in app_data and cannot read outside host secret.
    {
        let (broker_a, process, observed) = build_broker("inst-mode-a", &bytes_mode_a);
        let err_prov = broker_a
            .handle(make_req(
                "bad-prov",
                "harness.start_run",
                serde_json::json!({ "provider": "claude", "prompt": "hi" }),
            ))
            .await
            .unwrap_err();
        assert_eq!(err_prov.code, "CAPABILITY_REQUIRED");

        let err_scope = broker_a
            .handle(make_req(
                "bad-scope",
                "harness.start_run",
                serde_json::json!({ "provider": "codex", "grantId": "fg_any", "prompt": "hi" }),
            ))
            .await
            .unwrap_err();
        assert_eq!(err_scope.code, "FORBIDDEN_SCOPE");

        let started = broker_a
            .handle(make_req(
                "mode-a-run",
                "harness.start_run",
                serde_json::json!({ "provider": "codex", "prompt": "WRITE_AND_PROBE" }),
            ))
            .await
            .expect("mode A start_run");
        let run_id = started["runId"].as_str().unwrap().to_string();
        assert_eq!(started["scope"], "app_data");
        assert_eq!(started["state"], "running");

        let mut stdout = String::new();
        let mut cursor = 0u64;
        let mut done = false;
        for _ in 0..100 {
            let poll = broker_a
                .handle(make_req(
                    "poll-a",
                    "harness.poll_events",
                    serde_json::json!({ "runId": run_id, "cursor": cursor }),
                ))
                .await
                .expect("poll mode A");
            assert!(
                !poll
                    .to_string()
                    .contains(worktree.path().to_string_lossy().as_ref()),
                "host path leaked in harness poll: {poll}"
            );
            for ev in poll["events"].as_array().unwrap() {
                if ev["type"] == "output" && ev["stream"] == "stdout" {
                    stdout.push_str(ev["text"].as_str().unwrap());
                }
            }
            cursor = poll["nextCursor"].as_u64().unwrap();
            if poll["done"] == true {
                done = true;
                assert_eq!(poll["state"], "completed", "mode A poll={poll}");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(done, "mode A run should complete");
        assert!(stdout.contains("OUTSIDE_BLOCKED"), "stdout={stdout}");
        assert!(!stdout.contains("LEAKED_OUTSIDE"), "stdout={stdout}");

        drop(process);
        assert!(observed.was_reaped());
    }

    // 3. Mode B (approved_folders): RO grant write check, RW startRun->sendPrompt->pollEvents,
    //    cancelRun, and RevokeAppFolderGrant live teardown.
    let grant_req_ro = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "inst-mode-b".into(),
        operation_id: None,
        path: ro_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_cmd_ro = KernelCommand::from_local_request("g-ro", None, None, &grant_req_ro);
    let LocalDaemonResponse::AppFolderGranted {
        grant: ro_grant, ..
    } = runtime
        .execute_app_control_request(&grant_cmd_ro, &grant_req_ro)
        .await
        .unwrap()
    else {
        panic!("expected RO grant");
    };

    let grant_req_rw = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "inst-mode-b".into(),
        operation_id: None,
        path: rw_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadWrite,
    });
    let grant_cmd_rw = KernelCommand::from_local_request("g-rw", None, None, &grant_req_rw);
    let LocalDaemonResponse::AppFolderGranted {
        grant: rw_grant, ..
    } = runtime
        .execute_app_control_request(&grant_cmd_rw, &grant_req_rw)
        .await
        .unwrap()
    else {
        panic!("expected RW grant");
    };

    let (broker_b, process_b, observed_b) = build_broker("inst-mode-b", &bytes_mode_b);

    // Missing grantId fails with GRANT_NOT_FOUND.
    let err_no_grant = broker_b
        .handle(make_req(
            "b-no-grant",
            "harness.start_run",
            serde_json::json!({ "provider": "codex", "prompt": "hi" }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_no_grant.code, "GRANT_NOT_FOUND");

    // requiresWrite on RO grant fails with READ_ONLY_GRANT.
    let err_ro = broker_b
        .handle(make_req(
            "b-ro-write",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": ro_grant.grant_id,
                "requiresWrite": true,
                "prompt": "hi"
            }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_ro.code, "READ_ONLY_GRANT");

    // Two-step start_run (ready) -> send_prompt -> poll_events on RW grant.
    let ready = broker_b
        .handle(make_req(
            "b-ready",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": rw_grant.grant_id,
                "requiresWrite": true
            }),
        ))
        .await
        .expect("start_run ready");
    assert_eq!(ready["state"], "ready");
    let run_id_b = ready["runId"].as_str().unwrap().to_string();

    let launched = broker_b
        .handle(make_req(
            "b-send",
            "harness.send_prompt",
            serde_json::json!({ "runId": run_id_b, "prompt": "WRITE_AND_PROBE" }),
        ))
        .await
        .expect("send_prompt");
    assert_eq!(launched["state"], "running");

    let mut stdout_b = String::new();
    let mut cursor_b = 0u64;
    let mut done_b = false;
    for _ in 0..100 {
        let poll = broker_b
            .handle(make_req(
                "poll-b",
                "harness.poll_events",
                serde_json::json!({ "runId": run_id_b, "cursor": cursor_b }),
            ))
            .await
            .expect("poll mode B");
        assert!(
            !poll
                .to_string()
                .contains(worktree.path().to_string_lossy().as_ref()),
            "host path leaked in mode B poll: {poll}"
        );
        for ev in poll["events"].as_array().unwrap() {
            if ev["type"] == "output" && ev["stream"] == "stdout" {
                stdout_b.push_str(ev["text"].as_str().unwrap());
            }
        }
        cursor_b = poll["nextCursor"].as_u64().unwrap();
        if poll["done"] == true {
            done_b = true;
            assert_eq!(poll["state"], "completed", "mode B poll={poll}");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(done_b, "mode B run should complete");
    assert!(stdout_b.contains("OUTSIDE_BLOCKED"), "stdout_b={stdout_b}");
    assert!(stdout_b.contains("NOTES=rw-project"), "stdout_b={stdout_b}");
    assert_eq!(
        std::fs::read_to_string(rw_dir.join("harness-out.txt"))
            .unwrap()
            .trim(),
        "from-harness"
    );

    // cancelRun terminates a sleeping harness cleanly.
    let sleep_run = broker_b
        .handle(make_req(
            "b-sleep-cancel",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": rw_grant.grant_id,
                "requiresWrite": false,
                "prompt": "SLEEP_FOREVER"
            }),
        ))
        .await
        .expect("start sleeping run");
    let cancel_id = sleep_run["runId"].as_str().unwrap().to_string();
    let cancelled = broker_b
        .handle(make_req(
            "b-cancel",
            "harness.cancel_run",
            serde_json::json!({ "runId": cancel_id }),
        ))
        .await
        .expect("cancel_run");
    assert_eq!(cancelled["state"], "cancelled");

    // RevokeAppFolderGrant while a Mode B harness is running terminates it before ack
    // and blocks subsequent launches with GRANT_REVOKED.
    let revoke_sleep = broker_b
        .handle(make_req(
            "b-sleep-revoke",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": rw_grant.grant_id,
                "requiresWrite": false,
                "prompt": "SLEEP_FOREVER"
            }),
        ))
        .await
        .expect("start run before revoke");
    let revoke_run_id = revoke_sleep["runId"].as_str().unwrap().to_string();
    let revoke_req = LocalDaemonRequest::RevokeAppFolderGrant(RevokeAppFolderGrantRequest {
        installation_id: "inst-mode-b".into(),
        grant_id: rw_grant.grant_id.clone(),
    });
    let revoke_cmd = KernelCommand::from_local_request("rev-rw", None, None, &revoke_req);
    assert!(matches!(
        runtime
            .execute_app_control_request(&revoke_cmd, &revoke_req)
            .await,
        Some(LocalDaemonResponse::AppFolderGrantRevoked { .. })
    ));

    // Poll should settle to revoked promptly.
    let mut saw_revoked = false;
    for _ in 0..80 {
        let poll = broker_b
            .handle(make_req(
                "poll-revoked",
                "harness.poll_events",
                serde_json::json!({ "runId": revoke_run_id, "cursor": 0 }),
            ))
            .await
            .expect("poll revoked run");
        if poll["done"] == true {
            saw_revoked = poll["state"] == "revoked";
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        saw_revoked,
        "running harness must terminate as revoked on RevokeAppFolderGrant"
    );

    let err_after_revoke = broker_b
        .handle(make_req(
            "b-after-revoke",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": rw_grant.grant_id,
                "prompt": "hi"
            }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_after_revoke.code, "GRANT_REVOKED");

    // Broker drain terminates any active harness launched by this worker generation.
    let drain_sleep = broker_b
        .handle(make_req(
            "b-sleep-drain",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": ro_grant.grant_id,
                "requiresWrite": false,
                "prompt": "SLEEP_FOREVER"
            }),
        ))
        .await
        .expect("start run before drain");
    let _drain_run_id = drain_sleep["runId"].as_str().unwrap().to_string();
    broker_b.begin_draining();
    let err_draining = broker_b
        .handle(make_req(
            "b-during-drain",
            "harness.start_run",
            serde_json::json!({
                "provider": "codex",
                "grantId": ro_grant.grant_id,
                "prompt": "hi"
            }),
        ))
        .await
        .unwrap_err();
    assert_eq!(err_draining.code, "APP_STOPPING");
    broker_b.drain().await;

    drop(process_b);
    assert!(observed_b.was_reaped());
}

#[tokio::test]
async fn folder_request_card_admits_into_room_while_user_app_view_is_open() {
    let worktree = crate::test_support::TestWorktree::new("folder-card-user-view-r933");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    let _ = install_signed_node_app(
        &store,
        &owner,
        "inst-view-folder",
        "com.example.viewfolder",
        Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            ..Capabilities::default()
        },
    );

    let target_dir = worktree.path().join("ApprovedFromView");
    std::fs::create_dir_all(&target_dir).unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // Open a native UserAppView so validation_session() routes to "" (user domain).
    let view = runtime
        .app_control()
        .user_views()
        .open(
            &owner,
            crate::runtime::app_views::AppViewBinding {
                owner: owner.clone(),
                installation: "inst-view-folder".into(),
                generation: 1,
                logical_tab: None,
                panel: Default::default(),
            },
            "client_native",
        )
        .unwrap();
    assert_eq!(runtime.validation_session(&owner).as_deref(), Some(""));
    assert_eq!(
        runtime.room_validation_session(&owner).as_deref(),
        Some(session.id())
    );

    let op_id = "folder-pick-user-view-933";
    runtime
        .app_control()
        .folder_grants()
        .create_pending_request(
            &owner,
            "inst-view-folder",
            op_id,
            "Need approved folder while native App view is open",
            AppFolderAccessMode::ReadWrite,
            100,
        )
        .unwrap();

    runtime.app_folder_request_pass().await;

    let card_id = format!("app_folder_request_{op_id}");
    let owner_cards = runtime.list_owner_interactions(&owner);
    assert!(
        owner_cards.iter().any(|c| c.interaction_id == card_id),
        "folder request card must be admitted into owner's Room even while a UserAppView is open; cards={owner_cards:?}"
    );

    runtime
        .resolve_terminal_runtime_interaction(
            session.id(),
            &card_id,
            "approve_folder",
            Some(&target_dir.to_string_lossy()),
            Some(&owner),
        )
        .await
        .expect("approve folder card via Room interaction");

    let mut granted = None;
    for _ in 0..40 {
        let status = runtime
            .app_control()
            .folder_grants()
            .request_status(&owner, "inst-view-folder", op_id)
            .unwrap()
            .unwrap();
        if status.state == "granted" {
            granted = status.grant_id;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let grant_id = granted.expect("folder request should settle as granted");
    assert!(grant_id.starts_with("fg_"), "grant_id={grant_id}");

    runtime
        .app_control()
        .user_views()
        .close(&owner, &view.view_id);
}

#[cfg(unix)]
#[tokio::test]
async fn harness_poll_events_bounds_encoded_frame_size_under_json_escaping() {
    use std::os::unix::fs::PermissionsExt;

    let worktree = crate::test_support::TestWorktree::new("harness-frame-budget-r933");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    // Fake CLI that emits 1 MiB of `"` (2x JSON expansion) or 256 KiB of `\x01` (6x JSON expansion).
    let bin_dir = worktree.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_codex: PathBuf = bin_dir.join("fake-codex-escape.sh");
    let script = "#!/bin/sh\n\
prompt=\"\"\n\
for arg in \"$@\"; do prompt=\"$arg\"; done\n\
if [ \"$prompt\" = \"QUOTES_1MIB\" ]; then\n\
  head -c 1048576 /dev/zero | tr '\\0' '\"'\n\
  exit 0\n\
fi\n\
if [ \"$prompt\" = \"CTRL_256KIB\" ]; then\n\
  head -c 262144 /dev/zero | tr '\\0' '\\001'\n\
  exit 0\n\
fi\n\
exit 0\n";
    std::fs::write(&fake_codex, script).unwrap();
    let mut perms = std::fs::metadata(&fake_codex).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_codex, perms).unwrap();

    struct RestoreEnv(Option<std::ffi::OsString>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("CHARIOX_CODEX_BIN", v),
                None => std::env::remove_var("CHARIOX_CODEX_BIN"),
            }
        }
    }
    let _restore = {
        let prev = std::env::var_os("CHARIOX_CODEX_BIN");
        std::env::set_var("CHARIOX_CODEX_BIN", &fake_codex);
        RestoreEnv(prev)
    };

    let (bytes_mode_a, pub_key) = install_signed_node_app(
        &store,
        &owner,
        "inst-escape-a",
        "com.example.escapea",
        Capabilities {
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["codex".into()],
            }),
            ..Capabilities::default()
        },
    );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let native = Arc::new(
        tokio::task::spawn_blocking(NativeFixture::compile)
            .await
            .unwrap()
            .unwrap(),
    );
    let handle = tokio::runtime::Handle::current();
    let package = verify_app(
        &bytes_mode_a,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![pub_key]),
    )
    .unwrap();
    let catalog = store
        .active_app_event_catalog(&owner, "inst-escape-a")
        .unwrap();
    let (process, observed) = native
        .spawn_for_generation_blocking(
            Mode::Ready,
            &package,
            catalog.installation_id(),
            catalog.generation(),
        )
        .unwrap();
    let broker = app_backend_broker::broker(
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

    let mut _signals = Vec::new();
    let mut make_req = |id: &str, method: &str, params: serde_json::Value| {
        let (signal, cancellation) = BrokerCancellation::fixture();
        _signals.push(signal);
        BrokerRequest {
            id: id.into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(15),
            cancellation,
            callers: Vec::new(),
            open_calls: Vec::new(),
        }
    };

    for (prompt, expected_byte, expected_len) in [
        ("QUOTES_1MIB", b'"', 1024 * 1024usize),
        ("CTRL_256KIB", 0x01u8, 256 * 1024usize),
    ] {
        let started = broker
            .handle(make_req(
                "start-esc",
                "harness.start_run",
                serde_json::json!({ "provider": "codex", "prompt": prompt }),
            ))
            .await
            .expect("start escape run");
        let run_id = started["runId"].as_str().unwrap().to_string();

        let mut collected = String::new();
        let mut cursor = 0u64;
        let mut pages = 0usize;
        let mut done = false;
        for _ in 0..200 {
            let poll = broker
                .handle(make_req(
                    "poll-esc",
                    "harness.poll_events",
                    serde_json::json!({ "runId": run_id, "cursor": cursor }),
                ))
                .await
                .expect("poll escape run");
            let frame = serde_json::json!({
                "type": "broker.result",
                "id": "poll-esc",
                "result": poll,
            });
            let frame_bytes = serde_json::to_vec(&frame).unwrap().len();
            assert!(
                frame_bytes <= chariox_app_runtime::wire::MAX_FRAME_BYTES,
                "prompt={prompt} page={pages} encoded frame {frame_bytes} exceeded MAX_FRAME_BYTES ({})",
                chariox_app_runtime::wire::MAX_FRAME_BYTES
            );
            pages += 1;
            for ev in poll["events"].as_array().unwrap() {
                if ev["type"] == "output" && ev["stream"] == "stdout" {
                    collected.push_str(ev["text"].as_str().unwrap());
                }
            }
            let next_cursor = poll["nextCursor"].as_u64().unwrap();
            assert!(next_cursor >= cursor);
            cursor = next_cursor;
            if poll["done"] == true {
                assert_eq!(poll["state"], "completed", "prompt={prompt} poll={poll}");
                done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(done, "prompt={prompt} should finish");
        assert_eq!(
            collected.len(),
            expected_len,
            "prompt={prompt} should preserve all captured output bytes"
        );
        assert!(
            collected.as_bytes().iter().all(|&b| b == expected_byte),
            "prompt={prompt} output bytes corrupted"
        );
    }

    drop(process);
    assert!(observed.was_reaped());
}

#[tokio::test]
async fn folder_list_dir_paginates_under_wire_frame_limit_for_max_long_filenames() {
    let worktree = crate::test_support::TestWorktree::new("folder-list-frame-budget-r933");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = app.durable_state_store();

    let (bytes_folder, pub_key) = install_signed_node_app(
        &store,
        &owner,
        "inst-bigdir",
        "com.example.bigdir",
        Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            ..Capabilities::default()
        },
    );

    // 4,095 regular files with 255-byte ASCII names (~1.19 MiB if returned in one frame).
    let big_dir = worktree.path().join("BigFolder");
    std::fs::create_dir_all(&big_dir).unwrap();
    let file_count = 4095usize;
    let padding = "a".repeat(245);
    for i in 0..file_count {
        let name = format!("f{i:04}_{padding}.txt");
        assert_eq!(name.len(), 255);
        std::fs::write(big_dir.join(name), b"").unwrap();
    }

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let native = Arc::new(
        tokio::task::spawn_blocking(NativeFixture::compile)
            .await
            .unwrap()
            .unwrap(),
    );
    let handle = tokio::runtime::Handle::current();

    let grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "inst-bigdir".into(),
        operation_id: None,
        path: big_dir.to_string_lossy().into_owned(),
        mode: AppFolderAccessMode::ReadOnly,
    });
    let grant_cmd = KernelCommand::from_local_request("grant-big", None, None, &grant_req);
    let LocalDaemonResponse::AppFolderGranted { grant, .. } = runtime
        .execute_app_control_request(&grant_cmd, &grant_req)
        .await
        .unwrap()
    else {
        panic!("expected AppFolderGranted");
    };

    let package = verify_app(
        &bytes_folder,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![pub_key]),
    )
    .unwrap();
    let catalog = store
        .active_app_event_catalog(&owner, "inst-bigdir")
        .unwrap();
    let (process, observed) = native
        .spawn_for_generation_blocking(
            Mode::Ready,
            &package,
            catalog.installation_id(),
            catalog.generation(),
        )
        .unwrap();
    let broker = app_backend_broker::broker(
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

    let mut _signals = Vec::new();
    let mut make_req = |id: &str, method: &str, params: serde_json::Value| {
        let (signal, cancellation) = BrokerCancellation::fixture();
        _signals.push(signal);
        BrokerRequest {
            id: id.into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(15),
            cancellation,
            callers: Vec::new(),
            open_calls: Vec::new(),
        }
    };

    let mut all_names = std::collections::BTreeSet::new();
    let mut cursor: Option<u64> = None;
    let mut pages = 0usize;
    let worktree_str = worktree.path().to_string_lossy().into_owned();
    loop {
        let mut params = serde_json::json!({
            "grantId": grant.grant_id,
            "path": "",
        });
        if let Some(c) = cursor {
            params["cursor"] = serde_json::json!(c);
        }
        let page = broker
            .handle(make_req("list-big", "folders.list_dir", params))
            .await
            .expect("folders.list_dir page");
        let frame = serde_json::json!({
            "type": "broker.result",
            "id": "list-big",
            "result": page,
        });
        let frame_bytes = serde_json::to_vec(&frame).unwrap().len();
        assert!(
            frame_bytes <= chariox_app_runtime::wire::MAX_FRAME_BYTES,
            "list_dir page={pages} encoded frame {frame_bytes} exceeded MAX_FRAME_BYTES ({})",
            chariox_app_runtime::wire::MAX_FRAME_BYTES
        );
        assert!(!page.to_string().contains(&worktree_str));
        let entries = page["entries"].as_array().unwrap();
        assert!(!entries.is_empty(), "each page must make forward progress");
        for entry in entries {
            let name = entry["name"].as_str().unwrap().to_string();
            assert!(all_names.insert(name), "duplicate entry across pages");
        }
        pages += 1;
        match page.get("nextCursor").and_then(|v| v.as_u64()) {
            Some(next) => {
                assert_eq!(page["truncated"], true);
                cursor = Some(next);
            }
            None => {
                assert_eq!(page["truncated"], false);
                break;
            }
        }
        assert!(pages <= 32, "pagination should converge in bounded pages");
    }
    assert!(pages >= 2, "4,095 x 255-byte listing must span >= 2 pages");
    assert_eq!(all_names.len(), file_count);

    drop(process);
    assert!(observed.was_reaped());
}
