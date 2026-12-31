// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::durable_state::{
    app_installation_staging::AppVerifiedInstallationMutation as Install,
    app_publishers::AppPublisherMutation,
    apps::{AppRegistryMutation, AppRegistryOutcome},
};
#[allow(unused_imports)]
use crate::runtime::state::DaemonAppStateExt as _;
use chariox_app_runtime::{
    installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
    publisher_trust::TrustDecision,
    release_store::StageBudget,
};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Scratch, DurableKernelStateStore) {
    let root =
        std::env::temp_dir().join(format!("client-app-view-{:032x}", rand::random::<u128>()));
    std::fs::create_dir(&root).unwrap();
    let store = DurableKernelStateStore::open_owned(root.join("kernel.db")).unwrap();
    install(&store);
    (Scratch(root), store)
}

fn install(store: &DurableKernelStateStore) {
    install_for(store, "alice", "installed");
}

fn install_for(store: &DurableKernelStateStore, owner: &str, installation_id: &str) {
    let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
    install_package(store, owner, installation_id, &bytes, publisher);
}

fn install_package(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    bytes: &[u8],
    publisher: TrustedPublisher,
) {
    store
        .mutate_app_publisher(
            owner,
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: decision(&format!("enroll-{}", publisher.key_id)),
                now_ms: 1,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let verified = chariox_app_package::verify_app(
        bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let AppRegistryOutcome::Update(update) = store
        .mutate_verified_app_installation(
            owner,
            Install::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 2,
            },
        )
        .unwrap()
    else {
        panic!("staged")
    };
    for mutation in [
        AppRegistryMutation::Decide {
            token: update.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "approve".into(),
                    authority_ref: "kernel-test".into(),
                },
            },
            now_ms: 3,
        },
        AppRegistryMutation::Quiesce {
            token: update.token.clone(),
            now_ms: 4,
        },
        AppRegistryMutation::MarkPrepared {
            token: update.token.clone(),
            now_ms: 5,
        },
    ] {
        store.mutate_app_installation(owner, mutation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            owner,
            Install::Commit {
                token: update.token,
                now_ms: 6,
            },
        )
        .unwrap();
}
fn decision(id: &str) -> TrustDecision {
    TrustDecision {
        decision_id: id.into(),
        authority_ref: "kernel-test".into(),
    }
}
fn test_vault_config() -> UserCredentialVaultConfig {
    UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::ProcessMemory,
        ..Default::default()
    }
}
fn open(views: &ClientAppViews, store: &DurableKernelStateStore) -> Descriptor {
    let Response::Opened(view) = views
        .handle(
            store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into(),
            },
        )
        .unwrap()
    else {
        panic!("opened")
    };
    *view
}
fn read(id: &str, offset: u32, max_bytes: u32) -> Request {
    Request::Read {
        view_id: id.into(),
        offset,
        max_bytes,
    }
}

#[tokio::test]
async fn client_app_view_delivery_uses_signed_controls_and_bounded_generation_lease() {
    let (_scratch, store) = setup();
    let views = ClientAppViews::default();
    let view = open(&views, &store);
    let subject = serde_json::json!({ "schema": "chariox.package-signature.v2",
        "manifest": serde_json::from_str::<serde_json::Value>(&view.bundle.manifest).unwrap(),
        "inventory": serde_json::from_str::<serde_json::Value>(&view.bundle.inventory).unwrap() });
    use ed25519_dalek::Verifier;
    let key: [u8; 32] = BASE64
        .decode(&view.trust.public_key)
        .unwrap()
        .try_into()
        .unwrap();
    let signature = BASE64
        .decode(view.bundle.signature["value"].as_str().unwrap())
        .unwrap();
    ed25519_dalek::VerifyingKey::from_bytes(&key)
        .unwrap()
        .verify(
            &serde_json::to_vec(&subject).unwrap(),
            &ed25519_dalek::Signature::from_slice(&signature).unwrap(),
        )
        .unwrap();
    let vault_cfg = test_vault_config();
    let mut bytes = Vec::new();
    loop {
        let Response::Chunk {
            offset,
            body_base64,
            eof,
            ..
        } = views
            .handle(
                &store,
                &vault_cfg,
                "alice",
                read(&view.view_id, bytes.len() as u32, 7),
            )
            .unwrap()
        else {
            panic!("chunk")
        };
        assert_eq!(offset as usize, bytes.len());
        let part = BASE64.decode(body_base64).unwrap();
        assert!(part.len() <= 7);
        bytes.extend(part);
        if eof {
            break;
        }
    }
    assert_eq!(bytes, b"<!doctype html><title>prepared</title>");
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 0)),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            read(&view.view_id, 0, MAX_CHUNK_BYTES + 1)
        ),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            read(&view.view_id, bytes.len() as u32, 1)
        ),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(&store, &vault_cfg, "bob", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "bob",
            Request::Close {
                view_id: view.view_id.clone()
            }
        ),
        Err(Error::NotFound)
    ));
    views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::Check {
                view_id: view.view_id.clone(),
            },
        )
        .unwrap();
    let expiration = views
        .deliveries
        .lock()
        .unwrap()
        .get(&view.view_id)
        .unwrap()
        .expiration
        .clone();
    views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::Close {
                view_id: view.view_id.clone(),
            },
        )
        .unwrap();
    tokio::task::yield_now().await;
    assert!(
        expiration.is_finished(),
        "Close cancels the lease timer instead of accumulating tasks"
    );
    assert!(views.deliveries.lock().unwrap().is_empty());
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn client_app_view_delivery_revocation_uninstall_and_expiry_reject_cached_authority() {
    for cause in ["revoke", "uninstall", "expiry"] {
        let (_scratch, store) = setup();
        let vault_cfg = test_vault_config();
        let views = ClientAppViews::default();
        let view = open(&views, &store);
        let generation: u64 = view.generation.parse().unwrap();
        let binding = AppViewBinding {
            owner: "alice".into(),
            installation: "installed".into(),
            generation,
            panel: Default::default(),
            logical_tab: None,
        };
        let user_view = views.user_views.open("alice", binding, "desktop").unwrap();
        views
            .user_views
            .lease("alice", &user_view.view_id, tokio::time::Instant::now());
        let Response::VaultFieldRegistered { field_handle, .. } = views
            .handle(
                &store,
                &vault_cfg,
                "alice",
                Request::RegisterVaultField {
                    view_id: user_view.view_id.clone(),
                    field_name: "pin".into(),
                    field_kind: crate::local::ClientAppViewVaultFieldKind::PaymentSecret,
                },
            )
            .unwrap()
        else {
            panic!("vault field registered")
        };
        match cause {
            "revoke" => {
                store
                    .mutate_app_publisher(
                        "alice",
                        AppPublisherMutation::Revoke {
                            publisher_id: "com.example".into(),
                            key_id: "developer-1".into(),
                            expected_revision: 1,
                            decision: decision("revoke"),
                            now_ms: 9,
                        },
                    )
                    .unwrap();
            }
            "uninstall" => {
                store
                    .mutate_app_installation(
                        "alice",
                        AppRegistryMutation::Uninstall {
                            installation_id: "installed".into(),
                            expected_generation: generation,
                            now_ms: 9,
                        },
                    )
                    .unwrap();
            }
            _ => {
                let mut registry = views.deliveries.lock().unwrap();
                Arc::get_mut(registry.get_mut(&view.view_id).unwrap())
                    .unwrap()
                    .expires = Instant::now();
            }
        }
        assert!(
            matches!(
                views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
                Err(Error::Conflict)
            ),
            "{cause}"
        );
        assert!(
            views.deliveries.lock().unwrap().is_empty(),
            "{cause} drops its release lease"
        );
        let scope = AppViewVaultScope {
            owner_id: "alice".into(),
            installation_id: "installed".into(),
            view_id: user_view.view_id.clone(),
            generation,
        };
        if cause == "expiry" {
            // Expiring the 60-second ClientAppView asset delivery lease must NOT clear Vault
            // handles for the still-open UserAppView.
            assert!(
                views
                    .vault
                    .validate_handle_for_scope(&scope, &field_handle)
                    .is_ok(),
                "asset delivery expiry must preserve live UserAppView Vault handles"
            );
        } else {
            // Revocation or uninstall invalidates the UserAppView and clears its Vault handles.
            assert!(
                matches!(
                    views.handle(
                        &store,
                        &vault_cfg,
                        "alice",
                        Request::RegisterVaultField {
                            view_id: user_view.view_id.clone(),
                            field_name: "second".into(),
                            field_kind: crate::local::ClientAppViewVaultFieldKind::Password,
                        },
                    ),
                    Err(Error::Conflict)
                ),
                "{cause} rejects UserAppView Vault registration"
            );
            assert!(
                matches!(
                    views.vault.validate_handle_for_scope(&scope, &field_handle),
                    Err(AppViewVaultError::UnknownFieldHandle)
                ),
                "{cause} clears Vault field handles"
            );
        }
    }
}

#[tokio::test]
async fn client_app_view_router_uses_terminal_owner_and_refuses_agents() {
    use crate::{
        app::DaemonApp,
        config::DaemonConfig,
        local::{KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse},
        runtime::{
            command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource},
            router::CommandRouter,
        },
    };
    let root = std::env::temp_dir().join(format!("cv-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let _scratch = Scratch(root.clone());
    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config_path = root.join("config.toml");
    let socket = crate::test_support::TestSocketDirectory::new();
    config.local_socket_path = socket.path().join("kernel.sock");
    config.user_config.state.path = Some(root.join("kernel.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    install(&store);
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 2);
    for (owner, class, admitted) in [
        ("alice", KernelConnectionClass::Terminal, true),
        ("bob", KernelConnectionClass::Terminal, false),
        ("alice", KernelConnectionClass::KernelAgent, false),
    ] {
        let request = LocalDaemonRequest::ClientAppView(Request::Open {
            installation_id: "installed".into(),
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("client-view-{:032x}", rand::random::<u128>()),
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_kind: KernelCallerKind::RemoteClient,
                caller_id: "client".into(),
                client_id: Some("client".into()),
                user_id: Some(owner.into()),
                connection_class: Some(class),
                ..Default::default()
            },
            None,
            None,
            &request,
        );
        let response = router.dispatch(command, request).await;
        if admitted {
            assert!(
                matches!(
                    response,
                    Ok(LocalDaemonResponse::ClientAppView(Response::Opened(_)))
                ),
                "{response:?}"
            );
        } else {
            assert!(
                !matches!(response, Ok(LocalDaemonResponse::ClientAppView(_))),
                "{response:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_dev_install_of_a_room_opens_in_the_window_like_an_installed_app() {
    let (scratch, store) = setup();
    rusqlite::Connection::open(scratch.0.join("kernel.db"))
        .unwrap()
        .execute(
            "UPDATE app_installations SET channel='dev', dev_room_id='room-1' WHERE installation_id='installed'",
            [],
        )
        .unwrap();
    let views = ClientAppViews::default();
    let vault_cfg = test_vault_config();
    let view = open(&views, &store);
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
        Ok(Response::Chunk { .. })
    ));
    // The installation is still its owner's alone.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "bob",
            Request::Open {
                installation_id: "installed".into()
            }
        ),
        Err(Error::NotFound | Error::Conflict)
    ));
}

#[tokio::test]
async fn client_app_views_open_closes_during_preparing_update_and_reopens_after_abort() {
    let (_scratch, store) = setup();
    let views = ClientAppViews::default();
    let opened = open(&views, &store);

    // Entering PreparingUpdate snapshots the opened view and closes new Open admission.
    let notice = views
        .handoff()
        .begin_prepare_update("alice", "installed", 2, 1_000, None)
        .unwrap();
    assert_eq!(notice.participants, vec![opened.view_id.clone()]);
    assert!(matches!(
        views.handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into()
            }
        ),
        Err(Error::Conflict)
    ));

    // Aborting PreparingUpdate restores Open admission on generation 1 immediately.
    views
        .handoff()
        .abort_update("alice", "installed", &notice.handoff_id, "test_abort")
        .unwrap();
    let reopened = open(&views, &store);
    assert_eq!(reopened.generation, "1");

    // Closing both views removes them from the next PreparingUpdate participant snapshot.
    views
        .handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Close {
                view_id: opened.view_id,
            },
        )
        .unwrap();
    views
        .handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Close {
                view_id: reopened.view_id,
            },
        )
        .unwrap();
    let next_notice = views
        .handoff()
        .begin_prepare_update("alice", "installed", 2, 2_000, None)
        .unwrap();
    assert!(next_notice.participants.is_empty());
    assert!(views
        .handoff()
        .check_quiescence_ready("alice", "installed", &next_notice.handoff_id)
        .unwrap());
}

#[tokio::test]
async fn opportunistic_expiry_sweep_unregisters_expired_view_and_closing_view_unblocks_prepare() {
    let (_scratch, store) = setup();
    let views = ClientAppViews::default();
    let expired_view = open(&views, &store);

    // Expire `expired_view` before its timer fires, then open a second view which sweeps it.
    {
        let mut registry = views.deliveries.lock().unwrap();
        Arc::get_mut(registry.get_mut(&expired_view.view_id).unwrap())
            .unwrap()
            .expires = Instant::now() - Duration::from_secs(1);
    }
    let live_view = open(&views, &store);

    // Entering PreparingUpdate must contain ONLY `live_view`, NOT the swept `expired_view`!
    let notice = views
        .handoff()
        .begin_prepare_update("alice", "installed", 2, 1_000, None)
        .unwrap();
    assert_eq!(notice.participants, vec![live_view.view_id.clone()]);
    assert!(!views
        .handoff()
        .check_quiescence_ready("alice", "installed", &notice.handoff_id)
        .unwrap());

    // Closing `live_view` during PreparingUpdate immediately unblocks quiescence!
    views
        .handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Close {
                view_id: live_view.view_id,
            },
        )
        .unwrap();
    assert!(views
        .handoff()
        .check_quiescence_ready("alice", "installed", &notice.handoff_id)
        .unwrap());
}

#[tokio::test]
async fn open_durable_surfaces_storage_failure_and_open_or_held_resumes_after_abort() {
    let (scratch, store) = setup();

    // Pointing open_durable at an existing directory (unopenable as SQLite file) must fail
    // loudly with StorageUnavailable instead of silently switching to volatile memory.
    let broken_views = ClientAppViews::open_durable(&scratch.0);
    assert!(matches!(
        broken_views.handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into()
            }
        ),
        Err(Error::StorageUnavailable)
    ));

    // A held Open receives an OpenWaiter that wakes immediately when the update aborts,
    // allowing the caller to retry and succeed on the active generation.
    let views = ClientAppViews::open_durable(&scratch.0.join("handoff.db"));
    let first = open(&views, &store);
    let _notice = views
        .handoff()
        .begin_prepare_update("alice", "installed", 2, 1_000, None)
        .unwrap();
    let Err(waiter) = views.open_or_held(&store, "alice", "installed").unwrap() else {
        panic!("expected held OpenWaiter during PreparingUpdate");
    };
    views
        .handoff()
        .abort_active_handoff("alice", "installed", "precommit_failed")
        .unwrap();
    tokio::time::timeout(Duration::from_millis(200), waiter.wait())
        .await
        .expect("held waiter wakes on abort")
        .expect("abort wakes held waiter cleanly");
    let Ok(Response::Opened(resumed)) = views.open_or_held(&store, "alice", "installed").unwrap()
    else {
        panic!("expected Open to succeed after abort");
    };
    assert_eq!(resumed.generation, first.generation);

    // After precommit abort, a retry prepare from the same base generation succeeds cleanly,
    // and finalize only commits when the writer-confirmed generation matches!
    let retry_notice = views
        .handoff()
        .begin_prepare_update("alice", "installed", 2, 2_000, None)
        .unwrap();
    for view_id in [first.view_id, resumed.view_id] {
        views
            .handoff()
            .mark_prepare_ready(
                "alice",
                "installed",
                &retry_notice.handoff_id,
                &view_id,
                None,
                2_010,
            )
            .unwrap();
    }
    assert!(views
        .handoff()
        .commit_active_handoff_for_generation("alice", "installed", 99)
        .unwrap()
        .is_none());
    let committed = views
        .handoff()
        .commit_active_handoff_for_generation("alice", "installed", 2)
        .unwrap()
        .expect("matching generation commits active handoff");
    assert_eq!(committed.active_generation, 2);
}

#[tokio::test]
async fn staged_generation_skip_recovery_join_request_scoped_abort_and_store_reopen() {
    let (scratch, store) = setup();

    // 1. Durable handoff store recovers on retry when the blocking path condition clears.
    let db_path = scratch.0.join("recoverable-handoff.db");
    std::fs::create_dir(&db_path).unwrap();
    let recoverable = ClientAppViews::open_durable(&db_path);
    assert!(matches!(
        recoverable.handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into()
            }
        ),
        Err(Error::StorageUnavailable)
    ));
    std::fs::remove_dir(&db_path).unwrap();
    let opened = recoverable
        .handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into(),
            },
        )
        .expect("durable handoff store should reopen once path is writable");
    let Response::Opened(first) = opened else {
        panic!("expected Opened after durable reopen");
    };

    // 2. Request-scoped prepare/join/abort: an old Cancelled request cannot abort a newer request's
    // handoff, and recovery/status polling requeuing the same request joins its existing handoff.
    let handoff = recoverable.handoff();
    let (cand2, joined2) = handoff
        .begin_prepare_update_for_request("alice", "installed", 2, Some("req-cand-2"), 1_000, None)
        .unwrap();
    assert!(!joined2);
    // Recovery poll for the same request joins the active barrier cleanly instead of conflicting.
    let (cand2_rejoin, joined_same) = handoff
        .begin_prepare_update_for_request("alice", "installed", 2, Some("req-cand-2"), 1_010, None)
        .unwrap();
    assert!(joined_same);
    assert_eq!(cand2_rejoin.handoff_id, cand2.handoff_id);
    // A different request is still rejected with Conflict while req-cand-2 owns the barrier.
    assert!(handoff
        .begin_prepare_update_for_request("alice", "installed", 3, Some("req-other"), 1_020, None)
        .is_err());
    // Stale cancellation for an older request does NOT disturb req-cand-2's active handoff.
    assert!(handoff
        .abort_handoff_for_request("alice", "installed", "req-stale-1", "install_cancelled")
        .unwrap()
        .is_none());
    // Cancelling/aborting req-cand-2 releases its barrier.
    let aborted2 = handoff
        .abort_handoff_for_request("alice", "installed", "req-cand-2", "precommit_failed")
        .unwrap()
        .expect("matching request_id aborts its handoff");
    assert_eq!(aborted2.handoff_id, cand2.handoff_id);

    // 3. Staged generation after aborted candidate (gen 1 active -> candidate 2 aborted -> candidate 3):
    // arming with the writer's staged generation 3 lets commit_handoff_for_request finalize gen 3.
    let (cand3, joined3) = handoff
        .begin_prepare_update_for_request("alice", "installed", 3, Some("req-cand-3"), 2_000, None)
        .unwrap();
    assert!(!joined3);
    assert_eq!(cand3.next_generation, 3);
    handoff
        .mark_prepare_ready(
            "alice",
            "installed",
            &cand3.handoff_id,
            &first.view_id,
            None,
            2_010,
        )
        .unwrap();
    // Stale cancellation of req-cand-2 still cannot disturb req-cand-3.
    assert!(handoff
        .abort_handoff_for_request("alice", "installed", "req-cand-2", "install_cancelled")
        .unwrap()
        .is_none());
    let committed3 = handoff
        .commit_handoff_for_request("alice", "installed", 3, Some("req-cand-3"))
        .unwrap()
        .expect("staged generation 3 commits cleanly after aborted generation 2");
    assert_eq!(committed3.active_generation, 3);
    assert!(handoff
        .is_generation_fenced("alice", "installed", 1)
        .unwrap());
}

fn commit_generation_two(store: &DurableKernelStateStore) {
    let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
    let trust = store
        .trusted_app_publisher("alice", "com.example", "developer-1")
        .unwrap();
    let verified = chariox_app_package::verify_app(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let AppRegistryOutcome::Update(update) = store
        .mutate_verified_app_installation(
            "alice",
            Install::Stage {
                installation_id: "installed".into(),
                expected_generation: 1,
                candidate,
                now_ms: 10,
            },
        )
        .unwrap()
    else {
        panic!("staged gen 2")
    };
    for mutation in [
        AppRegistryMutation::Decide {
            token: update.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "approve-gen-2".into(),
                    authority_ref: "kernel-test".into(),
                },
            },
            now_ms: 11,
        },
        AppRegistryMutation::Quiesce {
            token: update.token.clone(),
            now_ms: 12,
        },
        AppRegistryMutation::MarkPrepared {
            token: update.token.clone(),
            now_ms: 13,
        },
    ] {
        store.mutate_app_installation("alice", mutation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            "alice",
            Install::Commit {
                token: update.token,
                now_ms: 14,
            },
        )
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn held_open_through_app_control_survives_full_replacement_commit() {
    let (_scratch, store) = setup();
    let control = crate::runtime::app_control::AppControlService::new(store.clone());
    let handoff = control.client_views().handoff();
    handoff
        .register_installation("alice", "installed", 1)
        .unwrap();
    let (_notice, _) = handoff
        .begin_prepare_update_for_request("alice", "installed", 2, Some("req-slow"), 1_000, None)
        .unwrap();

    let mut held_rx = handoff.subscribe_held_open_waiters("alice", "installed");
    let control_for_open = control.clone();
    let open_task = tokio::spawn(async move {
        control_for_open
            .client_view_request(
                "alice",
                Request::Open {
                    installation_id: "installed".into(),
                },
            )
            .await
    });

    // Synchronize deterministically on Open actually reaching the held waiter
    // (including spawn_blocking completion) before advancing virtual time.
    let held_count = *held_rx
        .wait_for(|count| *count >= 1)
        .await
        .expect("Open request must reach the handoff barrier before advancing time");
    assert_eq!(held_count, 1);
    tokio::task::yield_now().await;

    // Advance virtual time 65s (well past both the former 10s and 35s cutoffs)
    // to prove held Open survives a full slow replacement without premature Conflict.
    tokio::time::sleep(Duration::from_secs(65)).await;
    assert!(
        !open_task.is_finished(),
        "held Open must stay alive across the entire replacement lifetime"
    );

    // Commit generation 2 in durable state and finalize the handoff barrier.
    commit_generation_two(&store);
    let committed = handoff
        .commit_handoff_for_request("alice", "installed", 2, Some("req-slow"))
        .unwrap()
        .expect("matching generation 2 handoff commits");
    assert_eq!(committed.active_generation, 2);

    let result = open_task.await.unwrap();
    let Ok(Response::Opened(opened)) = result else {
        panic!("held Open should wake and return generation 2 descriptor: {result:?}");
    };
    assert_eq!(opened.generation, "2");
}

#[tokio::test]
async fn recovery_and_direct_start_cannot_bypass_prequiescence_barrier() {
    use crate::durable_state::app_installation_operations::{InstallInput, UpdateTarget};
    use crate::runtime::{app_lifecycle::LifecycleError, app_operation_budget::AppOperationBudget};

    let (_scratch, store) = setup();
    let control = crate::runtime::app_control::AppControlService::new(store.clone());

    // Mount a live generation-1 client view.
    let Response::Opened(mounted) = control
        .client_view_request(
            "alice",
            Request::Open {
                installation_id: "installed".into(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected mounted gen-1 view");
    };

    // Stage and approve an update operation (base_generation = 1, generation = 2).
    let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
    let trust = store
        .trusted_app_publisher("alice", "com.example", "developer-1")
        .unwrap();
    let verified = chariox_app_package::verify_app(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let digest = candidate.release_metadata().package_digest.clone();
    let budget = || AppOperationBudget::from_supervisor(|| false);
    store
        .reserve_app_install(
            "alice",
            "req-recovery-update",
            InstallInput {
                source: Default::default(),
                expected_upload_digest: None,
                session_id: "session".into(),
                upload_handle: format!("upload_{}", "c".repeat(64)),
                update: Some(UpdateTarget {
                    installation_id: "installed".into(),
                    expected_generation: 1,
                    begun_by_kernel: false,
                }),
                deployment: None,
                owner_turn_consent: None,
            },
            &digest,
            budget(),
        )
        .unwrap();
    let op = store
        .complete_app_install_preparation("alice", "req-recovery-update", candidate, budget())
        .unwrap();
    assert_eq!(op.token.base_generation, 1);
    assert_eq!(op.token.generation, 2);

    let handoff = control.client_views().handoff();

    // 1. Before any PreparingUpdate barrier is armed, neither recovery nor direct
    //    start_first_blocking may bypass the mounted view.
    assert!(!handoff
        .is_request_quiescent("alice", "installed", "req-recovery-update", 2)
        .unwrap());
    let before_barrier = control.lifecycle().start_first_blocking(
        "alice",
        "req-recovery-update",
        tokio::runtime::Handle::current(),
    );
    assert_eq!(before_barrier, Err(LifecycleError::Busy));

    // 2. While PreparingUpdate is armed and waiting for the mounted view's
    //    prepareReady, both recovery and direct start remain blocked.
    let (notice, joined) = handoff
        .begin_prepare_update_for_request(
            "alice",
            "installed",
            2,
            Some("req-recovery-update"),
            5_000,
            None,
        )
        .unwrap();
    assert!(!joined);
    assert!(!handoff
        .is_request_quiescent("alice", "installed", "req-recovery-update", 2)
        .unwrap());
    let during_prepare = control.lifecycle().start_first_blocking(
        "alice",
        "req-recovery-update",
        tokio::runtime::Handle::current(),
    );
    assert_eq!(during_prepare, Err(LifecycleError::Busy));

    // 3. Once the mounted view acknowledges prepareReady and pending writes are 0,
    //    the pre-quiescence gate opens for the matching request and generation.
    handoff
        .mark_prepare_ready(
            "alice",
            "installed",
            &notice.handoff_id,
            &mounted.view_id,
            None,
            5_010,
        )
        .unwrap();
    assert!(handoff
        .is_request_quiescent("alice", "installed", "req-recovery-update", 2)
        .unwrap());
    assert!(!handoff
        .is_direct_update_blocked("alice", "installed", "req-recovery-update", 2)
        .unwrap());

    // 4. Atomic claim-plus-quiescence check: if a racing abort fires before claim
    //    while a view is open, claiming returns Busy and start_first_blocking refuses
    //    to proceed without a barrier; once re-armed and ready, claiming atomically
    //    records lifecycle ownership so a subsequent abort_handoff_if_unclaimed cannot
    //    clear the barrier.
    let aborted = handoff
        .abort_handoff_if_unclaimed("alice", "installed", &notice.handoff_id, "racing_abort")
        .unwrap();
    assert!(aborted.is_some());
    assert_eq!(
        handoff
            .claim_quiescent_handoff_for_lifecycle(
                "alice",
                "installed",
                "req-recovery-update",
                1,
                2
            )
            .unwrap(),
        crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::Busy
    );
    assert_eq!(
        control.lifecycle().start_first_blocking(
            "alice",
            "req-recovery-update",
            tokio::runtime::Handle::current(),
        ),
        Err(LifecycleError::Busy)
    );

    let (rearmed, _) = handoff
        .begin_prepare_update_for_request(
            "alice",
            "installed",
            2,
            Some("req-recovery-update"),
            6_000,
            None,
        )
        .unwrap();
    assert_eq!(
        handoff
            .claim_quiescent_handoff_for_lifecycle(
                "alice",
                "installed",
                "req-recovery-update",
                1,
                2
            )
            .unwrap(),
        crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::Busy
    );
    handoff
        .mark_prepare_ready(
            "alice",
            "installed",
            &rearmed.handoff_id,
            &mounted.view_id,
            None,
            6_010,
        )
        .unwrap();
    let claimed = handoff
        .claim_quiescent_handoff_for_lifecycle("alice", "installed", "req-recovery-update", 1, 2)
        .unwrap();
    let crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::Claimed(token) = claimed
    else {
        panic!("expected atomic lifecycle handoff claim once quiescent: {claimed:?}");
    };
    assert!(handoff
        .abort_handoff_if_unclaimed("alice", "installed", &rearmed.handoff_id, "late_busy")
        .unwrap()
        .is_none());
    assert!(handoff
        .abort_handoff_for_token("alice", "installed", token, "test_cleanup")
        .unwrap()
        .is_some());
}

struct CapabilityIsolationEnvGuard {
    prev_iso: Option<std::ffi::OsString>,
    prev_volatile: Option<std::ffi::OsString>,
}

impl CapabilityIsolationEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev_iso = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT");
        let prev_volatile = std::env::var_os("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
        std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", path);
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
        Self {
            prev_iso,
            prev_volatile,
        }
    }
}

impl Drop for CapabilityIsolationEnvGuard {
    fn drop(&mut self) {
        match &self.prev_iso {
            Some(prev) => std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", prev),
            None => std::env::remove_var("CHARIOX_CAPABILITY_ISOLATION_ROOT"),
        }
        match &self.prev_volatile {
            Some(prev) => std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", prev),
            None => std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT"),
        }
    }
}

fn seed_test_vault_credential(vault_cfg: &UserCredentialVaultConfig, id: &str, secret_value: &str) {
    let registry = CharioxCredentialRegistry::user().unwrap();
    let service = RuntimeSecretService::with_vault_config(Vec::new(), vault_cfg).unwrap();
    service
        .upsert_vault_backed_credential_with_secret(
            &registry,
            crate::config::UserCredentialConfig {
                id: id.into(),
                description: None,
                source: UserCredentialSourceConfig::Vault { key: id.into() },
                allowed_hosts: vec!["127.0.0.1:8123".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: None,
            },
            secret_value,
            true,
        )
        .unwrap();
}

#[tokio::test]
async fn client_app_view_vault_register_fill_and_invalidation_through_router_and_app_control() {
    use crate::{
        app::DaemonApp,
        config::DaemonConfig,
        local::{
            ClientAppViewVaultFieldKind, KernelConnectionClass, LocalDaemonRequest,
            LocalDaemonResponse,
        },
        runtime::{
            client_app_view_vault::VAULT_MASK_PLACEHOLDER,
            command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource},
            router::CommandRouter,
        },
        session::DEFAULT_LOCAL_USER_ID,
    };

    let _env_lock = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("cv-vault-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let _scratch = Scratch(root.clone());
    let _iso = CapabilityIsolationEnvGuard::set(&root);

    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config_path = root.join("config.toml");
    let socket = crate::test_support::TestSocketDirectory::new();
    config.local_socket_path = socket.path().join("kernel.sock");
    config.user_config.state.path = Some(root.join("kernel.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    let vault_cfg = config.user_config.credential_vault.clone();

    seed_test_vault_credential(&vault_cfg, "desktop-vault-pin", "4829");
    seed_test_vault_credential(
        &vault_cfg,
        "desktop-vault-pass",
        "desktop-vault-live-secret",
    );

    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let app_control = app.app_control_service();
    install_for(&store, DEFAULT_LOCAL_USER_ID, "installed");
    install_for(&store, "bob", "bob-installed");
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 2);

    let dispatch_local =
        |owner: &str, class: KernelConnectionClass, request: LocalDaemonRequest| {
            let router = router.clone();
            let owner = owner.to_owned();
            async move {
                let command = KernelCommand::from_local_request_with_caller(
                    format!("client-view-vault-{:032x}", rand::random::<u128>()),
                    KernelCommandSource::RelayClient,
                    KernelCaller {
                        caller_kind: KernelCallerKind::RemoteClient,
                        caller_id: "client".into(),
                        client_id: Some("client".into()),
                        user_id: Some(owner),
                        connection_class: Some(class),
                        ..Default::default()
                    },
                    None,
                    None,
                    &request,
                );
                router.dispatch(command, request).await
            }
        };
    let dispatch = |owner: &str, class: KernelConnectionClass, req: Request| {
        dispatch_local(owner, class, LocalDaemonRequest::ClientAppView(req))
    };

    // 1. Owner opens BOTH a persistent native UserAppView (`user-app-*`) AND a 60-second
    // ClientAppView asset-delivery lease (`client-app-*`).
    let Ok(LocalDaemonResponse::UserAppViewOpened {
        view: user_view, ..
    }) = dispatch_local(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::OpenUserAppView(crate::local::OpenUserAppViewRequest {
            installation_id: "installed".into(),
            host: Some(crate::local::UserAppViewHost::ClientNative),
        }),
    )
    .await
    else {
        panic!("owner opened persistent native UserAppView");
    };
    assert!(user_view.view_id.starts_with("user-app-"));

    let Ok(LocalDaemonResponse::ClientAppView(Response::Opened(delivery))) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::Open {
            installation_id: "installed".into(),
        },
    )
    .await
    else {
        panic!("owner opened client asset delivery");
    };
    assert!(delivery.view_id.starts_with("client-app-"));

    // Ephemeral asset-delivery ID (`client-app-*`) must be rejected for Vault field registration.
    assert!(matches!(
        app_control
            .client_view_request(
                DEFAULT_LOCAL_USER_ID,
                Request::RegisterVaultField {
                    view_id: delivery.view_id.clone(),
                    field_name: "pin".into(),
                    field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
                },
            )
            .await,
        Err(Error::NotFound)
    ));

    // Register Vault fields against the persistent Desktop UserAppView (`user-app-*`).
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: pin_handle,
        ..
    })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await
    else {
        panic!("registered pin field handle");
    };
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: pass_handle,
        ..
    })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "password".into(),
            field_kind: ClientAppViewVaultFieldKind::Password,
        },
    )
    .await
    else {
        panic!("registered password field handle");
    };

    // 2. Agents are strictly refused on both RegisterVaultField and FillVaultField.
    let agent_reg = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::KernelAgent,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await;
    assert!(!matches!(
        agent_reg,
        Ok(LocalDaemonResponse::ClientAppView(_))
    ));
    let agent_fill = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::KernelAgent,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pin_handle.clone(),
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await;
    assert!(!matches!(
        agent_fill,
        Ok(LocalDaemonResponse::ClientAppView(_))
    ));

    // 3. A collaborator terminal (`"bob"`) with his own UserAppView still cannot read the owner's Vault.
    let Ok(LocalDaemonResponse::UserAppViewOpened { view: bob_view, .. }) = dispatch_local(
        "bob",
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::OpenUserAppView(crate::local::OpenUserAppViewRequest {
            installation_id: "bob-installed".into(),
            host: Some(crate::local::UserAppViewHost::ClientNative),
        }),
    )
    .await
    else {
        panic!("bob opened own UserAppView");
    };
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: bob_handle,
        ..
    })) = dispatch(
        "bob",
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: bob_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await
    else {
        panic!("bob registered own field");
    };
    let bob_fill = dispatch(
        "bob",
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: bob_view.view_id.clone(),
            field_handle: bob_handle,
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: None,
        },
    )
    .await;
    assert!(
        !matches!(bob_fill, Ok(LocalDaemonResponse::ClientAppView(_))),
        "collaborator must be refused Vault fill: {bob_fill:?}"
    );

    // 4. Owner fills PIN before closing the 60s asset delivery, then closes the asset delivery
    // and proves both masking AND a second FillVaultField still succeed on the live UserAppView.
    let pin_resp = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pin_handle.clone(),
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await
    .unwrap();
    assert!(!format!("{pin_resp:?}").contains("4829"));
    let LocalDaemonResponse::ClientAppView(Response::VaultFieldFilled {
        secret_value: pin_secret,
        claimed_agent_input,
        filling_agent_id,
        ..
    }) = pin_resp
    else {
        panic!("expected VaultFieldFilled");
    };
    assert_eq!(pin_secret.expose_secret(), "4829");
    assert!(claimed_agent_input);
    assert_eq!(filling_agent_id.as_deref(), Some("agent-helper"));

    // Close the 60-second asset-delivery lease (`client-app-*`).
    let Ok(LocalDaemonResponse::ClientAppView(Response::Closed { .. })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::Close {
            view_id: delivery.view_id.clone(),
        },
    )
    .await
    else {
        panic!("closed asset delivery");
    };

    // Second FillVaultField on the still-open UserAppView MUST still succeed after asset delivery closes.
    let pass_resp = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pass_handle.clone(),
            vault_credential_id: "desktop-vault-pass".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await
    .unwrap();
    assert!(!format!("{pass_resp:?}").contains("desktop-vault-live-secret"));
    let LocalDaemonResponse::ClientAppView(Response::VaultFieldFilled {
        secret_value: pass_secret,
        ..
    }) = pass_resp
    else {
        panic!("expected VaultFieldFilled");
    };
    assert_eq!(pass_secret.expose_secret(), "desktop-vault-live-secret");

    // Row 2989: a valid App view handle must refuse a `SiteLogin` entry before reading the Vault slot.
    let site_login_registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let site_login_pair =
        crate::config::SiteLogin::new("app-view-gh-user", "app-view-gh-pass").unwrap();
    let site_login_entry = crate::config::UserCredentialConfig {
        id: "desktop-site-login".into(),
        description: None,
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: "desktop-site-login".into(),
        },
        allowed_hosts: vec!["github.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Browser],
        injection: crate::config::UserCredentialInjectionConfig::Browser,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            use_binding: Some(crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::Site {
                    origin: "https://github.com".into(),
                },
                extra_targets: Vec::new(),
                value_kind: crate::config::VaultValueKind::SiteLogin,
            }),
            ..Default::default()
        }),
    };
    site_login_registry.upsert(site_login_entry).unwrap();
    let site_login_service =
        crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_cfg).unwrap();
    site_login_service
        .set_vault_secret("desktop-site-login", site_login_pair.canonical().as_str())
        .unwrap();
    let site_login_refused = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pin_handle.clone(),
            vault_credential_id: "desktop-site-login".into(),
            filling_agent_id: None,
        },
    )
    .await;
    assert!(
        !matches!(
            site_login_refused,
            Ok(LocalDaemonResponse::ClientAppView(
                Response::VaultFieldFilled { .. }
            ))
        ),
        "App view FillVaultField must refuse SiteLogin entry: {site_login_refused:?}"
    );
    assert!(
        !format!("{site_login_refused:?}").contains("app-view-gh-user")
            && !format!("{site_login_refused:?}").contains("app-view-gh-pass"),
        "refusal must never leak SiteLogin contents: {site_login_refused:?}"
    );

    // 5. View-scoped attribution and model-observation masking are keyed by `user_view.view_id`.
    let vault_registry = app_control.client_view_vault();
    let attr = vault_registry
        .attribution_for_handle(&pin_handle)
        .expect("filling-agent attribution recorded");
    assert!(attr.claimed_agent_input);
    assert_eq!(attr.filling_agent_id.as_deref(), Some("agent-helper"));

    let mask_scope = crate::runtime::client_app_view_vault::VaultMaskScopeKey {
        owner_id: DEFAULT_LOCAL_USER_ID.into(),
        installation_id: "installed".into(),
        view_id: user_view.view_id.clone(),
    };
    let mut payload = serde_json::json!({
        "pin": "PIN4829",
        "order_id": "4829",
        "detail": "Invalid desktop-vault-live-secret",
    });
    vault_registry.mask_json_for_model(&mask_scope, &mut payload);
    assert_eq!(payload["pin"], format!("PIN{VAULT_MASK_PLACEHOLDER}"));
    assert_eq!(payload["order_id"], "4829");
    assert_eq!(
        payload["detail"],
        format!("Invalid {VAULT_MASK_PLACEHOLDER}")
    );
    assert_eq!(
        vault_registry
            .mask_vault_values_for_model(&mask_scope, "Invalid value: desktop-vault-live-secret",),
        format!("Invalid value: {VAULT_MASK_PLACEHOLDER}")
    );

    // 6. Closing the persistent UserAppView (`CloseUserAppView`) immediately clears Vault handles,
    // attributions, and masking records.
    let Ok(LocalDaemonResponse::UserAppViewClosed { .. }) = dispatch_local(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::CloseUserAppView(crate::local::UserAppViewRequest {
            view_id: user_view.view_id.clone(),
        }),
    )
    .await
    else {
        panic!("closed UserAppView");
    };
    assert!(vault_registry.attribution_for_handle(&pin_handle).is_none());
    assert_eq!(
        vault_registry
            .mask_vault_values_for_model(&mask_scope, "Invalid value: desktop-vault-live-secret",),
        "Invalid value: desktop-vault-live-secret"
    );
    assert!(matches!(
        app_control
            .client_view_request(
                DEFAULT_LOCAL_USER_ID,
                Request::FillVaultField {
                    view_id: user_view.view_id,
                    field_handle: pin_handle,
                    vault_credential_id: "desktop-vault-pin".into(),
                    filling_agent_id: None,
                },
            )
            .await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn client_app_view_vault_storage_error_preserves_open_views_and_installation_masking() {
    use crate::local::ClientAppViewVaultFieldKind;
    use crate::runtime::client_app_view_vault::{
        OwnerVaultFillRequest, VaultMaskScopeKey, VAULT_MASK_PLACEHOLDER,
    };

    let (_scratch, store) = setup();
    let vault_cfg = test_vault_config();
    let views = ClientAppViews::default();
    let generation = store
        .check_owned_app_binding("alice", "installed")
        .unwrap()
        .generation;
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: "installed".into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let view_a = views
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    let view_b = views
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    views
        .views
        .register(&view_a.view_id, &view_a.view_id, binding.clone());
    views
        .views
        .register(&view_b.view_id, &view_b.view_id, binding.clone());
    views
        .user_views
        .lease("alice", &view_a.view_id, tokio::time::Instant::now());
    views
        .user_views
        .lease("alice", &view_b.view_id, tokio::time::Instant::now());
    let tracked_a = views
        .views
        .track_call(&view_a.view_id, &view_a.view_id, None);

    let Response::VaultFieldRegistered {
        field_handle: pin_handle_a,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a.view_id.clone(),
                field_name: "pin".into(),
                field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
            },
        )
        .unwrap()
    else {
        panic!("registered pin handle on view A");
    };
    let Response::VaultFieldRegistered {
        field_handle: pin_handle_b,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b.view_id.clone(),
                field_name: "pin".into(),
                field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
            },
        )
        .unwrap()
    else {
        panic!("registered pin handle on view B");
    };
    let Response::VaultFieldRegistered {
        field_handle: pass_handle_b,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b.view_id.clone(),
                field_name: "password".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        )
        .unwrap()
    else {
        panic!("registered password handle on view B");
    };

    views
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pin_handle_b,
            vault_credential_id: "vault-pin",
            resolved_secret_value: "4829",
            filling_agent_id: Some("agent-b"),
        })
        .unwrap();
    views
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pass_handle_b,
            vault_credential_id: "vault-pass",
            resolved_secret_value: "storage-vault-secret-99",
            filling_agent_id: Some("agent-b"),
        })
        .unwrap();

    let scope_b = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b.view_id.clone(),
        generation,
    };
    let mask_scope_b = VaultMaskScopeKey {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b.view_id.clone(),
    };
    let assert_view_b_intact = || {
        assert!(views.user_views.get("alice", &view_a.view_id).is_some());
        assert!(views.user_views.get("alice", &view_b.view_id).is_some());
        assert!(!tracked_a.is_cancelled());
        assert!(views
            .vault
            .validate_handle_for_scope(&scope_b, &pin_handle_b)
            .is_ok());
        assert!(views.vault.attribution_for_handle(&pin_handle_b).is_some());
        let mut payload = serde_json::json!({
            "pin": "PIN4829",
            "order_id": "4829",
            "detail": "Invalid storage-vault-secret-99",
        });
        views.vault.mask_json_for_model(&mask_scope_b, &mut payload);
        assert_eq!(payload["pin"], format!("PIN{VAULT_MASK_PLACEHOLDER}"));
        assert_eq!(payload["order_id"], "4829");
        assert_eq!(
            payload["detail"],
            format!("Invalid {VAULT_MASK_PLACEHOLDER}")
        );
    };

    // Fence the durable writer so `check_owned_app_binding` fails with `AppBindingError::Storage`.
    store.fence_writer().unwrap();
    assert!(matches!(
        store.check_owned_app_binding("alice", "installed"),
        Err(AppBindingError::Storage(_))
    ));

    // RegisterVaultField on view A returns StorageUnavailable and preserves both views and masking.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a.view_id.clone(),
                field_name: "code".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        ),
        Err(Error::StorageUnavailable)
    ));
    assert_view_b_intact();

    // FillVaultField on view A also returns StorageUnavailable and preserves both views and masking.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            Request::FillVaultField {
                view_id: view_a.view_id.clone(),
                field_handle: pin_handle_a,
                vault_credential_id: "vault-pin".into(),
                filling_agent_id: None,
            },
        ),
        Err(Error::StorageUnavailable)
    ));
    assert_view_b_intact();

    // Contrast: a genuine binding refusal (publisher revocation) closes view A, cancels its
    // tracked call, and clears installation Vault handles and masking.
    let (_scratch2, store2) = setup();
    let views2 = ClientAppViews::default();
    let view_a2 = views2
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    let view_b2 = views2
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    views2
        .views
        .register(&view_a2.view_id, &view_a2.view_id, binding.clone());
    views2
        .user_views
        .lease("alice", &view_a2.view_id, tokio::time::Instant::now());
    views2
        .user_views
        .lease("alice", &view_b2.view_id, tokio::time::Instant::now());
    let tracked_a2 = views2
        .views
        .track_call(&view_a2.view_id, &view_a2.view_id, None);
    let Response::VaultFieldRegistered {
        field_handle: handle_b2,
        ..
    } = views2
        .handle(
            &store2,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b2.view_id.clone(),
                field_name: "password".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        )
        .unwrap()
    else {
        panic!("registered handle on view B2");
    };
    views2
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &handle_b2,
            vault_credential_id: "vault-pass",
            resolved_secret_value: "storage-vault-secret-99",
            filling_agent_id: None,
        })
        .unwrap();
    store2
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Revoke {
                publisher_id: "com.example".into(),
                key_id: "developer-1".into(),
                expected_revision: 1,
                decision: decision("revoke"),
                now_ms: 9,
            },
        )
        .unwrap();
    assert!(matches!(
        views2.handle(
            &store2,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a2.view_id.clone(),
                field_name: "code".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        ),
        Err(Error::Conflict)
    ));
    assert!(views2.user_views.get("alice", &view_a2.view_id).is_none());
    assert!(tracked_a2.is_cancelled());
    let scope_b2 = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b2.view_id.clone(),
        generation,
    };
    assert!(views2
        .vault
        .validate_handle_for_scope(&scope_b2, &handle_b2)
        .is_err());
    let mask_scope_b2 = VaultMaskScopeKey {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b2.view_id.clone(),
    };
    assert_eq!(
        views2
            .vault
            .mask_vault_values_for_model(&mask_scope_b2, "Invalid storage-vault-secret-99"),
        "Invalid storage-vault-secret-99"
    );
}

fn publisher(publisher_id: &str, key_id: &str, signing_byte: u8) -> TrustedPublisher {
    TrustedPublisher {
        publisher_id: publisher_id.into(),
        key_id: key_id.into(),
        public_key: ed25519_dalek::SigningKey::from_bytes(&[signing_byte; 32]).verifying_key(),
    }
}

fn signed_app(
    store: &DurableKernelStateStore,
    installation_id: &str,
    signer: &TrustedPublisher,
    signing_byte: u8,
) {
    let bytes = crate::runtime::app_package_preparation::test_package::archive_signed(
        signing_byte,
        &format!("com.example.{installation_id}"),
        "1.0.0",
        serde_json::json!({"id": signer.publisher_id, "keyId": signer.key_id, "name": "Chariox"}),
        serde_json::json!({"network": [
            {"origin": "https://api.example.com", "methods": ["GET"]},
            {"origin": "https://cdn.example.com", "methods": ["GET"]},
            {"origin": "http://plain.example.com", "methods": ["GET"]}
        ]}),
    );
    install_package(store, "alice", installation_id, &bytes, signer.clone());
}

fn tier_of(
    views: &ClientAppViews,
    store: &DurableKernelStateStore,
    installation_id: &str,
) -> ClientAppViewTier {
    let Response::Opened(view) = views
        .handle(
            store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: installation_id.into(),
            },
        )
        .unwrap()
    else {
        panic!("opened")
    };
    view.tier
}

#[tokio::test]
async fn app_signed_by_a_chariox_publisher_key_is_trusted_with_its_declared_origins() {
    let (_scratch, store) = setup();
    let chariox = publisher("com.chariox", "builtin-1", 41);
    signed_app(&store, "mail", &chariox, 41);
    let views = ClientAppViews::default().with_chariox_publishers(vec![chariox]);

    assert_eq!(
        tier_of(&views, &store, "mail"),
        ClientAppViewTier::Trusted {
            allowed_origins: vec![
                "https://api.example.com".into(),
                "https://cdn.example.com".into()
            ]
        }
    );
    // The same package on a kernel that ships no Chariox key is an ordinary sideloaded App.
    assert_eq!(
        tier_of(&ClientAppViews::default(), &store, "mail"),
        ClientAppViewTier::Untrusted
    );
}

#[tokio::test]
async fn owner_enrolled_publisher_is_untrusted_even_when_it_names_chariox() {
    let (_scratch, store) = setup();
    let chariox = publisher("com.chariox", "builtin-1", 41);
    // A sideloaded App that claims the Chariox publisher identity under its own key: the owner
    // enrolled that key, so it installs, but only the signature decides the tier.
    let impostor = publisher("com.chariox", "builtin-2", 42);
    signed_app(&store, "impostor", &impostor, 42);
    let views = ClientAppViews::default().with_chariox_publishers(vec![chariox]);

    assert_eq!(
        tier_of(&views, &store, "impostor"),
        ClientAppViewTier::Untrusted
    );
    assert_eq!(
        tier_of(&views, &store, "installed"),
        ClientAppViewTier::Untrusted
    );
}

#[tokio::test]
async fn row_2566_live_publisher_pins_reload_without_restart() {
    let _guard = crate::env_lock::lock();
    let (_scratch, store) = setup();
    let pin_dir = crate::test_support::TestTempDir::new("r2566_live_pins");
    let prev = std::env::var_os("CHARIOX_BUILTIN_APPS_DIR");
    std::env::set_var("CHARIOX_BUILTIN_APPS_DIR", pin_dir.path());

    let chariox = publisher("com.chariox", "live-pin-1", 43);
    signed_app(&store, "sheets-live", &chariox, 43);
    // Production path: no startup snapshot override; tier() reads CHARIOX_BUILTIN_APPS_DIR live.
    let views = ClientAppViews::default();

    // 1. Before pin file exists: Untrusted.
    assert_eq!(
        tier_of(&views, &store, "sheets-live"),
        ClientAppViewTier::Untrusted
    );

    // 2. Add the 191-byte publisher pin file without recreating ClientAppViews: immediately Trusted.
    let pin_file = pin_dir.path().join("com.chariox.release.publisher.json");
    let pin_json = serde_json::json!({
        "publisher_id": chariox.publisher_id,
        "key_id": chariox.key_id,
        "public_key_base64": base64::engine::general_purpose::STANDARD.encode(chariox.public_key.as_bytes()),
    });
    std::fs::write(&pin_file, serde_json::to_vec_pretty(&pin_json).unwrap()).unwrap();
    assert!(matches!(
        tier_of(&views, &store, "sheets-live"),
        ClientAppViewTier::Trusted { .. }
    ));

    // 3. Delete the pin file without recreating ClientAppViews: immediately back to Untrusted.
    std::fs::remove_file(&pin_file).unwrap();
    assert_eq!(
        tier_of(&views, &store, "sheets-live"),
        ClientAppViewTier::Untrusted
    );

    match prev {
        Some(value) => std::env::set_var("CHARIOX_BUILTIN_APPS_DIR", value),
        None => std::env::remove_var("CHARIOX_BUILTIN_APPS_DIR"),
    }
}

#[tokio::test]
async fn row_2566_refused_and_untrusted_app_opens_log_app_version_and_reason() {
    let (_scratch, store) = setup();
    let capture = crate::logging::capture::start();

    let chariox = publisher("com.chariox", "builtin-1", 41);
    let other_key = publisher("com.chariox", "builtin-2", 42);
    signed_app(&store, "sheets-inst", &other_key, 42);
    let views = ClientAppViews::default().with_chariox_publishers(vec![chariox]);

    assert_eq!(
        tier_of(&views, &store, "sheets-inst"),
        ClientAppViewTier::Untrusted
    );
    let err = views
        .handle(
            &store,
            &UserCredentialVaultConfig::default(),
            "alice",
            Request::Open {
                installation_id: "missing-inst".into(),
            },
        )
        .unwrap_err();
    assert_eq!(err, Error::NotFound);

    let records = capture.records();
    assert!(
        records.iter().any(|line| {
            line.contains("app.view")
                && line.contains("untrusted_signer")
                && line.contains("builtin-2")
                && line.contains("1.0.0")
        }),
        "expected untrusted_signer warning with app/version/key_id, got: {records:?}"
    );
    assert!(
        records.iter().any(|line| {
            line.contains("app.view")
                && line.contains("App view open refused")
                && line.contains("missing-inst")
                && line.contains("active_release:NotActive")
        }),
        "expected refused open warning with installation_id and reason, got: {records:?}"
    );
}

#[test]
fn manifest_cannot_declare_its_own_tier() {
    let manifest = |extra: serde_json::Value| {
        let mut value = serde_json::json!({
            "schema": "chariox.app.v2", "appId": "com.example.forged", "version": "1.0.0",
            "publisher": {"id": "com.chariox", "keyId": "builtin-1", "name": "Chariox"},
            "appContractVersion": 3, "resourcePolicy": "chariox.app.resources.v1",
            "requiredFeatures": ["wasm-component"], "runtime": {"engine": "wasm", "component": "runtime/app.wasm"},
            "build": {"language": "fixture", "toolchain": "fixture", "sdkVersion": "1.0.0"},
            "ui": {"entry": "ui/index.html"}, "capabilities": {}
        });
        json_patch(&mut value, extra);
        serde_json::from_value::<chariox_app_package::v2::ManifestV2>(value)
    };
    assert!(manifest(serde_json::json!({})).is_ok());
    for forged in [
        serde_json::json!({"tier": {"kind": "trusted", "allowed_origins": []}}),
        serde_json::json!({"publisher": {"trusted": true}}),
    ] {
        assert!(
            manifest(forged.clone()).is_err(),
            "{forged} must be refused"
        );
    }
}

#[tokio::test]
async fn multi_chunk_read_caches_verified_entry_per_delivery_and_releases_on_close() {
    let (_scratch, store) = setup();
    let views = ClientAppViews::default();
    let opened = open(&views, &store);

    // Before the first Read, the delivery holds no cached entry bytes (cache-hit Open->Check->Close allocates 0 bytes).
    {
        let map = views.deliveries.lock().unwrap();
        let delivery = map.get(&opened.view_id).unwrap();
        assert!(delivery.cached_entry.lock().unwrap().is_none());
    }

    // Read in small chunks and reconstruct the full UI asset byte-for-byte.
    let mut assembled = Vec::new();
    let mut offset = 0_u32;
    let mut chunks = 0_usize;
    loop {
        let Response::Chunk {
            view_id,
            offset: got_offset,
            body_base64,
            eof,
        } = views
            .handle(
                &store,
                &test_vault_config(),
                "alice",
                read(&opened.view_id, offset, 32),
            )
            .unwrap()
        else {
            panic!("expected Chunk response");
        };
        assert_eq!(view_id, opened.view_id);
        assert_eq!(got_offset, offset);
        let decoded = BASE64.decode(body_base64).unwrap();
        assert!(!decoded.is_empty());
        assembled.extend_from_slice(&decoded);
        offset += decoded.len() as u32;
        chunks += 1;
        if eof {
            break;
        }
    }
    assert!(chunks > 1, "expected multi-chunk read");

    // Verify the delivery cached the verified entry once and serves exact length.
    {
        let map = views.deliveries.lock().unwrap();
        let delivery = map.get(&opened.view_id).unwrap();
        let cached = delivery.cached_entry.lock().unwrap();
        assert_eq!(cached.as_ref().map(|b| b.len()), Some(assembled.len()));
    }

    // Closing the delivery drops the entry and its cached bytes.
    let closed = views
        .handle(
            &store,
            &test_vault_config(),
            "alice",
            Request::Close {
                view_id: opened.view_id.clone(),
            },
        )
        .unwrap();
    assert!(matches!(closed, Response::Closed { .. }));
    assert!(views
        .deliveries
        .lock()
        .unwrap()
        .get(&opened.view_id)
        .is_none());
}

fn json_patch(target: &mut serde_json::Value, patch: serde_json::Value) {
    match (target, patch) {
        (serde_json::Value::Object(target), serde_json::Value::Object(patch)) => {
            for (key, value) in patch {
                json_patch(target.entry(key).or_insert(serde_json::Value::Null), value);
            }
        }
        (target, patch) => *target = patch,
    }
}
