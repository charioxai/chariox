use super::*;
use crate::durable_state::{
    app_installation_staging::AppVerifiedInstallationMutation as Install,
    app_publishers::AppPublisherMutation,
    apps::{AppRegistryMutation, AppRegistryOutcome},
};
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
    let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: decision("enroll"),
                now_ms: 1,
            },
        )
        .unwrap();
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
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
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
            "alice",
            Install::CreateAndStage {
                installation_id: "installed".into(),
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
        store.mutate_app_installation("alice", mutation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            "alice",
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
fn open(views: &ClientAppViews, store: &DurableKernelStateStore) -> Descriptor {
    let Response::Opened(view) = views
        .handle(
            store,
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
    let mut bytes = Vec::new();
    loop {
        let Response::Chunk {
            offset,
            body_base64,
            eof,
            ..
        } = views
            .handle(&store, "alice", read(&view.view_id, bytes.len() as u32, 7))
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
        views.handle(&store, "alice", read(&view.view_id, 0, 0)),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(&store, "alice", read(&view.view_id, 0, MAX_CHUNK_BYTES + 1)),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(&store, "alice", read(&view.view_id, bytes.len() as u32, 1)),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(&store, "bob", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        views.handle(
            &store,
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
            "alice",
            Request::Check {
                view_id: view.view_id.clone(),
            },
        )
        .unwrap();
    let expiration = views
        .views
        .lock()
        .unwrap()
        .get(&view.view_id)
        .unwrap()
        .expiration
        .clone();
    views
        .handle(
            &store,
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
    assert!(views.views.lock().unwrap().is_empty());
    assert!(matches!(
        views.handle(&store, "alice", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn client_app_view_delivery_revocation_uninstall_and_expiry_reject_cached_authority() {
    for cause in ["revoke", "uninstall", "expiry"] {
        let (_scratch, store) = setup();
        let views = ClientAppViews::default();
        let view = open(&views, &store);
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
                            expected_generation: view.generation.parse().unwrap(),
                            now_ms: 9,
                        },
                    )
                    .unwrap();
            }
            _ => {
                let mut registry = views.views.lock().unwrap();
                Arc::get_mut(registry.get_mut(&view.view_id).unwrap())
                    .unwrap()
                    .expires = Instant::now();
            }
        }
        assert!(
            matches!(
                views.handle(&store, "alice", read(&view.view_id, 0, 1)),
                Err(Error::Conflict)
            ),
            "{cause}"
        );
        assert!(
            views.views.lock().unwrap().is_empty(),
            "{cause} drops its release lease"
        );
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
    let view = open(&views, &store);
    assert!(matches!(
        views.handle(&store, "alice", read(&view.view_id, 0, 1)),
        Ok(Response::Chunk { .. })
    ));
    // The installation is still its owner's alone.
    assert!(matches!(
        views.handle(
            &store,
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
            "alice",
            Request::Close {
                view_id: opened.view_id,
            },
        )
        .unwrap();
    views
        .handle(
            &store,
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
        let mut registry = views.views.lock().unwrap();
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
        .expect("held waiter wakes on abort");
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

#[tokio::test(start_paused = true)]
async fn held_open_through_app_control_survives_slow_update_past_ten_seconds() {
    let (_scratch, store) = setup();
    let control = crate::runtime::app_control::AppControlService::new(store.clone());
    let handoff = control.client_views().handoff();
    handoff
        .register_installation("alice", "installed", 1)
        .unwrap();
    let (_notice, _) = handoff
        .begin_prepare_update_for_request("alice", "installed", 2, Some("req-slow"), 1_000, None)
        .unwrap();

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

    // Advance virtual time 15s (past the former 10s premature Conflict timeout, well within the
    // 35s supervisor+prepare budget), then release the barrier as the update completes.
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert!(
        !open_task.is_finished(),
        "held Open must stay alive while a legitimate slow update runs past 10s"
    );
    handoff
        .abort_handoff_for_request("alice", "installed", "req-slow", "slow_update_finished")
        .unwrap();

    let result = open_task.await.unwrap();
    assert!(
        matches!(result, Ok(Response::Opened(_))),
        "held Open should succeed after slow update releases barrier: {result:?}"
    );
}
