// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
mod agent_subscribe;
mod availability;
mod enrolled_owner;
mod generation;
mod local_access;
mod reconnect;
mod responsible;

use super::*;
use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
use crate::{
    app::DaemonApp,
    config::{DaemonConfig, PersistedCloudRelayProfile},
    runtime::router::CommandRouter,
};
use chariox_relay::{
    auth::{encode_test_token, RelayAction, RelayAuthVerifier, RelaySubjectKind, RelayTokenClaims},
    RelayConfig, RelayServer,
};
use tokio::sync::{oneshot, watch};

// Cloud discovery seeds notification inventory on the hosted transport; the
// fixture relay has no Cloud API, so read its metadata with the relay token.
async fn seed_presence(runtime: &KernelRuntimeState, config: &DaemonConfig, kernel: &str) {
    let mut config = config.clone();
    config.cloud_relay = None;
    let presence = crate::transport::relay_discovery::get_live_kernel(&config, kernel)
        .await
        .unwrap();
    runtime
        .owned
        .notification_inventory_projection
        .update(Default::default(), vec![presence]);
}

fn peer(
    f: &mut Fixture,
    url: &str,
    secret: &str,
) -> (Arc<CommandRouter>, KernelRuntimeState, DaemonConfig) {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = f
        .sessions
        .get_session(&f.session)
        .unwrap()
        .host_daemon_id()
        .into();
    config.host_machine_id = format!("machine-{}", config.daemon_id);
    config.user_config.state.path = Some(f.root.join("runtime/state.db").display().to_string());
    config.user_config_path = f.root.join("runtime/config.toml");
    config = config.with_session_history_root(f.root.join("history"));
    config.user_config.history.operational.path =
        Some(f.root.join("runtime/operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(f.root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(f.root.join("artifacts/index.db").display().to_string());
    config.relay_url = Some(url.into());
    config.relay_heartbeat_ms = 50;
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        realm_id: "wfnotify-fixture".into(),
        user_id: "local".into(),
        api_url: "http://127.0.0.1:1".into(),
        relay_url: url.into(),
        ..Default::default()
    });
    config.relay_token = Some(token(&config, secret, "local"));
    let app = DaemonApp::bootstrap(config.clone()).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    ));
    let runtime = router.runtime_state();
    f.store = runtime.owned.durable_state_store.clone();
    for session in f.sessions.list_sessions() {
        runtime
            .owned
            .session_store
            .write()
            .restore_session(session.clone());
        f.store
            .persist_workflow_runtime_transition(&session, "notification peer fixture")
            .unwrap();
    }
    (router, runtime, config)
}
fn token(config: &DaemonConfig, secret: &str, user: &str) -> String {
    let now = crate::session::unix_epoch_ms();
    encode_test_token(
        &RelayTokenClaims {
            issuer: "fixture".into(),
            subject: config.daemon_id.clone(),
            subject_kind: RelaySubjectKind::Kernel,
            realm_id: "wfnotify-fixture".into(),
            allowed_actions: vec![
                RelayAction::DaemonRegister,
                RelayAction::DaemonHeartbeat,
                RelayAction::PeerRequest,
                RelayAction::PeerEvent,
                RelayAction::ClientMetadataRead,
                RelayAction::PacketRoute,
            ],
            allowed_targets: None,
            issued_at_ms: now,
            expires_at_ms: now + 60_000,
            token_id: format!("fixture-{}", config.daemon_id),
            account_id: None,
            organization_id: None,
            user_id: Some(user.into()),
            device_id: None,
            machine_id: Some(config.host_machine_id.clone()),
            client_id: None,
            session_id: None,
            public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &config.relay_public_key,
            )),
            entitlements_version: None,
        },
        secret,
    )
    .unwrap()
}
async fn registered(
    registry: &Arc<tokio::sync::RwLock<chariox_relay::server::RelayRegistry>>,
    id: &str,
) {
    for _ in 0..100 {
        if registry
            .read()
            .await
            .daemon_in_realm("wfnotify-fixture", id)
            .is_some()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("MP-08 / MP-10: fixture kernel did not register");
}
#[test]
fn local_relay_current_subscribe_offline_retry_ack_loss_dedup_queue_and_unsubscribe() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(32 * 1024 * 1024)
                .enable_all()
                .build()
                .unwrap()
                .block_on(relay_drill())
        })
        .unwrap()
        .join()
        .unwrap();
}
// MP-08/MP-10/MP-11 security F8/F9: owner-wide transport is not worker authority.
#[test]
fn security_f8_slice_identity_cannot_read_home_notifications() {
    let mut f = Fixture::for_kernel("notification-home");
    let (_, runtime, _) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    let identity = chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "wfnotify-fixture".into(),
        subject: "slice:child".into(),
        subject_kind: RelaySubjectKind::Kernel,
        expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
        token_id: None,
        user_id: Some("local".into()),
        public_key_thumbprint: None,
    };
    assert!(runtime.same_owner_peer_user_id(&identity).is_none());
}

#[test]
fn private_relay_identity_cannot_claim_retained_cloud_owner() {
    // MP-08 / MP-10 / MP-11: only the Cloud relay vouches for Cloud owner claims.
    let mut f = Fixture::for_kernel("notification-home");
    let (_, runtime, mut config) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    let identity = chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "wfnotify-fixture".into(),
        subject: "home-peer".into(),
        subject_kind: RelaySubjectKind::Kernel,
        expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
        token_id: None,
        user_id: Some("local".into()),
        public_key_thumbprint: None,
    };
    assert_eq!(
        runtime.same_owner_peer_user_id(&identity).as_deref(),
        Some("local")
    );
    config.relay_url = Some("ws://operator-relay:49100".into());
    runtime.owned.config_projection.update(config);
    assert!(runtime.same_owner_peer_user_id(&identity).is_none());
}

#[test]
fn security_f8_local_worker_cannot_serve_home_notifications() {
    let mut f = Fixture::for_kernel("notification-worker");
    let (_, runtime, mut config) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    runtime.owned.config_projection.update(config);
    assert!(runtime
        .receive_workflow_notification_peer(
            "home-peer",
            "local",
            RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: VERSION
            }
        )
        .is_err());
}
// The run source kind travels in this response: a peer that does not know it must be refused at the
// protocol number, not answered with a variant it cannot read.
#[test]
fn a_peer_on_the_protocol_before_the_run_source_kind_is_refused() {
    let mut f = Fixture::for_kernel("run-source-peer");
    let (_, runtime, _) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    let ask = |protocol_version| {
        runtime.receive_workflow_notification_peer(
            "home-peer",
            "local",
            RelayPeerRequest::ListWorkflowNotificationSources { protocol_version },
        )
    };
    assert!(
        ask(438).is_err(),
        "peer protocol 438 cannot read workflow_run"
    );
    assert!(matches!(
        ask(VERSION),
        Ok(RelayPeerResponse::WorkflowNotificationSources { protocol_version, .. })
            if protocol_version == VERSION && protocol_version >= 440
    ));
    // Written out: installed kernels of v0.1.1 and v0.1.2 ask at 481 and read only an answer at 481.
    assert!(matches!(
        ask(481),
        Ok(RelayPeerResponse::WorkflowNotificationSources {
            protocol_version: 481,
            ..
        })
    ));
}

// The kernel registers a Room's owner-action source while listing; an owner at the user-source
// limit must still get its listing, with that source added.
#[test]
fn a_listing_at_the_source_limit_still_returns_every_source() {
    let mut f = Fixture::for_kernel("source-limit-peer");
    let (workflow, _, _) = f.workflow("source");
    let (_, runtime, _) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    let source = f.source(&workflow);
    let db = rusqlite::Connection::open(f.root.join("runtime/state.db")).unwrap();
    for n in 0..1023 {
        let mut filler = source.clone();
        filler.source_id = format!("filler-{n}");
        filler.exit_node_id = format!("filler-exit-{n}");
        db.execute(
            "INSERT INTO workflow_notification_exit_sources VALUES (?1,?2,?3,?4,?5,?6,1,?7)",
            rusqlite::params![
                filler.source_id,
                filler.owner_user_id,
                filler.kernel_id,
                filler.session_id,
                filler.workflow_id,
                filler.exit_node_id,
                serde_json::to_string(&filler).unwrap()
            ],
        )
        .unwrap();
    }
    let Ok(RelayPeerResponse::WorkflowNotificationSources { sources, .. }) = runtime
        .receive_workflow_notification_peer(
            "home-peer",
            "local",
            RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: VERSION,
            },
        )
    else {
        panic!("a listing at the source limit must not fail")
    };
    assert!(sources.iter().any(|s| s.source_id == source.source_id));
    assert!(sources.iter().any(|s| s.name == "Agent needs your action"));
}

fn machine_identity(subject: &str) -> chariox_relay::protocol::RelayCallerIdentity {
    chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "wfnotify-fixture".into(),
        subject: subject.into(),
        subject_kind: RelaySubjectKind::Machine,
        expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
        token_id: None,
        user_id: Some("local".into()),
        public_key_thumbprint: None,
    }
}

// Environment Import runs on a leased worker and asks the source kernel itself.
#[tokio::test]
async fn environment_import_reaches_the_source_from_a_leased_worker() {
    let mut f = Fixture::for_kernel("environment-worker");
    let (_, runtime, mut config) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    runtime.owned.config_projection.update(config);
    let error = runtime
        .send_same_owner_peer_request(
            "local",
            "source-kernel",
            RelayPeerRequest::ReadProjectEnvironment {
                project_id: "project".into(),
            },
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
    assert!(
        !error.to_string().contains("home kernel"),
        "the worker refused to ask: {error}"
    );
    let identity = machine_identity("home-machine");
    assert_eq!(
        runtime.environment_peer_user_id(&identity).as_deref(),
        Some("local")
    );
    // Notifications keep their home-only restriction.
    assert!(runtime.same_owner_peer_user_id(&identity).is_none());
}

#[tokio::test]
async fn environment_peer_path_stays_closed_to_slices() {
    let mut f = Fixture::for_kernel("environment-slice");
    let (_, runtime, mut config) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    assert!(runtime
        .environment_peer_user_id(&machine_identity("slice:child"))
        .is_none());
    config.daemon_id = "slice:child".into();
    runtime.owned.config_projection.update(config);
    assert!(runtime
        .environment_peer_user_id(&machine_identity("home-machine"))
        .is_none());
    assert!(runtime
        .send_same_owner_peer_request(
            "local",
            "source-kernel",
            RelayPeerRequest::ReadProjectEnvironment {
                project_id: "project".into(),
            },
            Duration::from_millis(500),
        )
        .await
        .is_err());
}

#[tokio::test]
async fn security_f9_member_cannot_refresh_profile_owner_inventory() {
    let mut f = Fixture::for_kernel("notification-home");
    let (_, runtime, _) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    assert!(runtime
        .refresh_notification_sources_from_inventory("member", false)
        .await
        .is_err());
    assert!(f
        .store
        .notification_cached_sources("member")
        .unwrap()
        .is_empty());
}
// A room member lists this room's sources only: nothing cached from other kernels and
// nothing of the owner's other rooms.
#[tokio::test]
async fn member_lists_only_this_rooms_sources() {
    let mut f = Fixture::for_kernel("notification-home");
    let mut room = f.sessions.get_session(&f.session).unwrap();
    room.add_member(
        "member",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    f.sessions.restore_session(room);

    let (workflow, _, _) = f.workflow("source");
    let (_, runtime, mut config) = peer(&mut f, "ws://127.0.0.1:1", "test-only");
    let source = f.source(&workflow);
    let mut remote = summaries(
        &runtime.owned.session_store.read(),
        std::slice::from_ref(&source),
    )
    .remove(0);
    remote.source_id = "remote-source".into();
    remote.kernel_id = "other-home".into();
    runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::Cache {
            owner: "local".into(),
            kernel: remote.kernel_id.clone(),
            sources: vec![remote],
        })
        .unwrap();
    for standalone in [false, true] {
        if standalone {
            config.cloud_relay = None;
            runtime.owned.config_projection.update(config.clone());
        }
        let LocalDaemonResponse::WorkflowNotifications { sources, .. } = runtime
            .execute_workflow_notification_command(
                LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                    session_id: f.session.clone(),
                }),
                "member",
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            sources
                .iter()
                .filter(|s| s.kind == crate::local::NotificationSourceKind::WorkflowExit)
                .map(|s| s.source_id.as_str())
                .collect::<Vec<_>>(),
            vec![source.source_id.as_str()],
            "standalone={standalone}"
        );
    }
}

async fn relay_drill() {
    let relay_config = RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: None,
    };
    let secret = format!("fixture-{:032x}", rand::random::<u128>());
    let server = Arc::new(RelayServer::with_auth_verifier(
        relay_config,
        RelayAuthVerifier::test_issuer("fixture", &secret, None),
    ));
    let listener = server.bind_listener().await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let registry = server.registry();
    let (server_tx, server_rx) = oneshot::channel();
    let server_copy = server.clone();
    let server_task = tokio::spawn(async move {
        server_copy
            .run_listener_until(listener, async {
                let _ = server_rx.await;
            })
            .await
            .unwrap();
    });
    let mut source = Fixture::for_kernel("wfnotify-source");
    let (a, _, _) = source.workflow("reviewer");
    let mut target = Fixture::for_kernel("wfnotify-target");
    let (b, _, bp) = target.workflow("subscriber");
    let (sr, source_runtime, mut sc) = peer(&mut source, &url, &secret);
    let (tr, target_runtime, mut tc) = peer(&mut target, &url, &secret);
    sc.relay_token = Some(token(&sc, &secret, "local"));
    tc.relay_token = Some(token(&tc, &secret, "local"));
    source_runtime.owned.config_projection.update(sc.clone());
    target_runtime.owned.config_projection.update(tc.clone());
    let (source_tx, source_rx) = watch::channel(false);
    let (target_tx, target_rx) = watch::channel(false);
    let source_connector = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router_and_static_relay(
            sr.clone(),
            source_runtime.owned.relay_state().clone(),
            source_rx,
            url.clone(),
            sc.relay_token.clone().unwrap(),
        ),
    );
    let target_connector = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router_and_static_relay(
            tr.clone(),
            target_runtime.owned.relay_state().clone(),
            target_rx,
            url.clone(),
            tc.relay_token.clone().unwrap(),
        ),
    );
    registered(&registry, &sc.daemon_id).await;
    registered(&registry, &tc.daemon_id).await;
    for _ in 0..100 {
        if source_runtime.owned.relay_state().read().await.connected()
            && target_runtime.owned.relay_state().read().await.connected()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    seed_presence(&target_runtime, &tc, &sc.daemon_id).await;
    seed_presence(&source_runtime, &sc, &tc.daemon_id).await;
    let source_record = source.source(&a);
    let response = target_runtime
        .notification_peer(
            "local",
            &sc.daemon_id,
            RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: VERSION,
            },
        )
        .await
        .unwrap();
    let RelayPeerResponse::WorkflowNotificationSources { sources, .. } = response else {
        panic!("wrong source list")
    };
    // The workflow exit, Room action and person cards remain alongside one project feed.
    let mut feeds = sources
        .iter()
        .filter(|s| s.kind == crate::local::NotificationSourceKind::Feed);
    let feed = feeds.next().expect("the owner's project updates");
    assert_eq!(feed.exit_node_id, "software_updates");
    assert!(feeds.next().is_none());
    assert_eq!(sources.len(), 4);
    assert!(sources
        .iter()
        .any(|s| s.source_id == source_record.source_id));
    target
        .store
        .notify(NotificationOperation::Cache {
            owner: "local".into(),
            kernel: sc.daemon_id.clone(),
            sources,
        })
        .unwrap();
    target_runtime
        .refresh_notification_sources_from_inventory("local", false)
        .await
        .unwrap();
    assert!(!target.store.notification_cached_sources("local").unwrap()[0].available);
    target_runtime
        .refresh_notification_sources_from_inventory("local", true)
        .await
        .unwrap();
    assert!(target.store.notification_cached_sources("local").unwrap()[0].available);
    let LocalDaemonResponse::WorkflowNotificationAttached { subscription } = target_runtime
        .execute_workflow_notification_command(
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                options: None,
                session_id: target.session.clone(),
                source_id: source_record.source_id.clone(),
                publication_ref: bp.clone(),
            }),
            "local",
        )
        .await
        .unwrap()
    else {
        panic!("wrong attach")
    };
    // Same-owner identity is taken from verified relay claims, never the body.
    let identity = chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "wfnotify-fixture".into(),
        subject: tc.daemon_id.clone(),
        subject_kind: RelaySubjectKind::Kernel,
        expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
        token_id: None,
        user_id: Some("other-owner".into()),
        public_key_thumbprint: None,
    };
    assert!(source_runtime.same_owner_peer_user_id(&identity).is_none());
    let mut bad = subscription.clone();
    bad.owner_user_id = "other-owner".into();
    assert!(target_runtime
        .notification_peer(
            "local",
            &sc.daemon_id,
            RelayPeerRequest::SubscribeWorkflowNotifications {
                protocol_version: VERSION,
                source_id: source_record.source_id.clone(),
                target_ref: bad,
                generation: 1,
            }
        )
        .await
        .is_err());
    // Target accepts while paused; ACK never means a target run finished.
    target
        .sessions
        .update_workflow_prompt_queue(
            &target.session,
            &b,
            &subscription.queue_id,
            None,
            None,
            Some(false),
        )
        .unwrap();
    target.persist();
    target_runtime
        .owned
        .session_store
        .write()
        .restore_session(target.sessions.get_session(&target.session).unwrap());
    source.complete(
        &a,
        "review-complete",
        None,
        crate::session::WorkflowRunStatus::Completed,
        "MP-08 / MP-10 private fixture output",
    );
    source_runtime
        .owned
        .session_store
        .write()
        .restore_session(source.sessions.get_session(&source.session).unwrap());
    target_tx.send(true).unwrap();
    target_connector.await.unwrap();
    source_runtime.route_remote_workflow_notifications().await;
    assert_eq!(source.candidates(false).len(), 0); // delayed, still durable
    let pending = source
        .store
        .notification_candidates(false, crate::session::unix_epoch_ms() + 6000, 8)
        .unwrap();
    assert_eq!(pending.len(), 1);
    let (target_tx, target_rx) = watch::channel(false);
    let target_connector = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router_and_static_relay(
            tr.clone(),
            target_runtime.owned.relay_state().clone(),
            target_rx,
            url.clone(),
            tc.relay_token.clone().unwrap(),
        ),
    );
    registered(&registry, &tc.daemon_id).await;
    for _ in 0..100 {
        if source_runtime.owned.relay_state().read().await.connected()
            && target_runtime.owned.relay_state().read().await.connected()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    seed_presence(&source_runtime, &sc, &tc.daemon_id).await;
    seed_presence(&target_runtime, &tc, &sc.daemon_id).await;
    let envelope = pending[0].1.clone();
    // Admit once while source still has no ACK (lost response seam).
    assert!(matches!(
        source_runtime
            .notification_peer(
                "local",
                &tc.daemon_id,
                RelayPeerRequest::DeliverWorkflowNotification {
                    protocol_version: VERSION,
                    subscription_id: subscription.subscription_id.clone(),
                    envelope: envelope.clone()
                }
            )
            .await
            .unwrap(),
        RelayPeerResponse::WorkflowNotificationAccepted {
            ack: WorkflowNotificationAck::Accepted
        }
    ));
    source
        .store
        .notify(NotificationOperation::Retry {
            subscription_id: subscription.subscription_id.clone(),
            source_id: envelope.source_id.clone(),
            occurrence_id: envelope.occurrence_id.clone(),
            accepted: false,
            at: 0,
        })
        .unwrap();
    source_runtime.route_remote_workflow_notifications().await;
    assert!(source.candidates(false).is_empty());
    assert_eq!(target.candidates(true).len(), 1);
    target_runtime.owned.route_workflow_notifications();
    assert_eq!(
        target
            .store
            .notification_candidates(true, crate::session::unix_epoch_ms() + 2000, 8)
            .unwrap()
            .len(),
        1
    );
    target
        .sessions
        .update_workflow_prompt_queue(
            &target.session,
            &b,
            &subscription.queue_id,
            None,
            None,
            Some(true),
        )
        .unwrap();
    target.persist();
    target_runtime
        .owned
        .session_store
        .write()
        .restore_session(target.sessions.get_session(&target.session).unwrap());
    target
        .store
        .notify(NotificationOperation::Retry {
            subscription_id: subscription.subscription_id.clone(),
            source_id: envelope.source_id.clone(),
            occurrence_id: envelope.occurrence_id.clone(),
            accepted: true,
            at: 0,
        })
        .unwrap();
    target_runtime.owned.route_workflow_notifications();
    assert_eq!(
        target_runtime
            .owned
            .session_store
            .read()
            .get_session(&target.session)
            .unwrap()
            .workflow_queued_prompts()
            .len(),
        1
    );
    assert!(target_runtime
        .notification_peer(
            "local",
            &sc.daemon_id,
            RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: 70
            }
        )
        .await
        .is_err());
    let (_, sourcesubs, _) = source.store.notification_inventory("local").unwrap();
    assert_eq!(sourcesubs.len(), 1);
    source_runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: source.session.clone(),
                    workflow_ref: a.clone(),
                    enabled: false,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap();
    // The existing connector clears discovery on disconnect. Restore the
    // relay's live presence before testing an online source's empty answer.
    seed_presence(&target_runtime, &tc, &sc.daemon_id).await;
    target_runtime
        .refresh_notification_sources_from_inventory("local", true)
        .await
        .unwrap();
    assert!(
        target
            .store
            .notification_cached_sources("local")
            .unwrap()
            .iter()
            .all(|s| s.source_id != source_record.source_id),
        "MP-08 / MP-10: a disabled source must leave the persistent source cache"
    );
    let LocalDaemonResponse::WorkflowNotifications { subscriptions, .. } = target_runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                session_id: target.session.clone(),
            }),
            "local",
        )
        .unwrap()
    else {
        panic!("wrong inventory")
    };
    assert!(!subscriptions[0].source_available);
    target_runtime
        .execute_workflow_notification_command(
            LocalDaemonRequest::DetachWorkflowNotification(DetachWorkflowNotificationRequest {
                session_id: target.session.clone(),
                subscription_id: subscription.subscription_id.clone(),
            }),
            "local",
        )
        .await
        .unwrap();
    assert!(source
        .store
        .notification_inventory("local")
        .unwrap()
        .1
        .is_empty());
    // MP-11 F8: authenticated, same-owner relay access does not grant
    // kernel-wide notification authority on a lease worker. These kinds
    // have no lease selector, so all four must fail at the caller boundary.
    sc.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    source_runtime.owned.config_projection.update(sc.clone());
    for request in [
        RelayPeerRequest::ListWorkflowNotificationSources {
            protocol_version: VERSION,
        },
        RelayPeerRequest::SubscribeWorkflowNotifications {
            protocol_version: VERSION,
            source_id: source_record.source_id.clone(),
            target_ref: subscription.clone(),
            generation: 1,
        },
        RelayPeerRequest::UnsubscribeWorkflowNotifications {
            protocol_version: VERSION,
            subscription_id: subscription.subscription_id.clone(),
            generation: 2,
        },
        RelayPeerRequest::DeliverWorkflowNotification {
            protocol_version: VERSION,
            subscription_id: subscription.subscription_id.clone(),
            envelope: envelope.clone(),
        },
    ] {
        match target_runtime
            .notification_peer("local", &sc.daemon_id, request)
            .await
        {
            Err(DaemonError::RelayTransport { code, .. }) => {
                assert_eq!(code, "kernel_runtime_role_denied");
            }
            other => {
                panic!("MP-11 F8: worker notification authority must be denied: {other:?}")
            }
        }
    }
    source_tx.send(true).unwrap();
    target_tx.send(true).unwrap();
    source_connector.await.unwrap();
    target_connector.await.unwrap();
    server_tx.send(()).unwrap();
    server_task.await.unwrap();
    drop(sr);
    drop(tr);
    drop(source_runtime);
    drop(target_runtime);
    cleanup(source);
    cleanup(target);
}
