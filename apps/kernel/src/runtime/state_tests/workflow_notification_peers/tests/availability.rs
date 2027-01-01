//! MP-08 / MP-10: a notification trigger follows the reachability of its source kernel within
//! seconds, without waiting for the Cloud inventory to change.
use super::reconnect::{both_connected, connect};
use super::*;
use crate::local::{KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::KernelCommand;
use crate::session::{AgentTriggerNotificationSource, AgentTriggerSource};

pub(super) fn on_a_big_stack<F: std::future::Future<Output = ()> + Send + 'static>(drill: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(32 * 1024 * 1024)
                .enable_all()
                .build()
                .unwrap()
                .block_on(drill)
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A source kernel and a target kernel behind a real relay; the target follows one source of the
/// source kernel with an agent notification trigger saved the way the product saves it.
pub(super) struct Drill {
    pub(super) source: Fixture,
    pub(super) target: Fixture,
    pub(super) source_runtime: KernelRuntimeState,
    pub(super) target_runtime: KernelRuntimeState,
    source_connection: Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)>,
    target_connection: (watch::Sender<bool>, tokio::task::JoinHandle<()>),
    source_router: Arc<CommandRouter>,
    target_router: Arc<CommandRouter>,
    source_config: DaemonConfig,
    target_config: DaemonConfig,
    registry: Arc<tokio::sync::RwLock<chariox_relay::server::RelayRegistry>>,
    url: String,
    server_tx: oneshot::Sender<()>,
    server_task: tokio::task::JoinHandle<()>,
    pub(super) workflow: String,
    trigger_id: String,
}

impl Drill {
    async fn start() -> Self {
        let mut drill = Self::connect().await;
        drill.refresh_cache().await;
        drill.follow().await;
        drill
    }

    /// Both kernels connected through the relay, nothing cached and nobody following.
    pub(super) async fn connect() -> Self {
        let secret = format!("fixture-{:032x}", rand::random::<u128>());
        let server = Arc::new(RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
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
        let mut source = Fixture::for_kernel("wfavail-source");
        let (workflow, _, _) = source.workflow("reviewer");
        let mut target = Fixture::for_kernel("wfavail-target");
        let (source_router, source_runtime, mut sc) = peer(&mut source, &url, &secret);
        let (tr, target_runtime, mut tc) = peer(&mut target, &url, &secret);
        sc.relay_token = Some(token(&sc, &secret, "local"));
        tc.relay_token = Some(token(&tc, &secret, "local"));
        source_runtime.owned.config_projection.update(sc.clone());
        target_runtime.owned.config_projection.update(tc.clone());
        let source_connection = connect(&source_router, &source_runtime, &sc, &url).await;
        let target_connection = connect(&tr, &target_runtime, &tc, &url).await;
        registered(&registry, &sc.daemon_id).await;
        registered(&registry, &tc.daemon_id).await;
        both_connected(&source_runtime, &target_runtime).await;
        seed_presence(&target_runtime, &tc, &sc.daemon_id).await;
        seed_presence(&source_runtime, &sc, &tc.daemon_id).await;
        source.source(&workflow);
        Self {
            source,
            target,
            source_runtime,
            target_runtime,
            source_connection: Some(source_connection),
            target_connection,
            source_router,
            target_router: tr,
            source_config: sc,
            target_config: tc,
            registry,
            url,
            server_tx,
            server_task,
            workflow,
            trigger_id: String::new(),
        }
    }

    /// The inventory refresh: the target caches what the source kernel lists.
    async fn refresh_cache(&self) {
        let RelayPeerResponse::WorkflowNotificationSources { sources, .. } = self
            .target_runtime
            .notification_peer(
                "local",
                &self.source_config.daemon_id,
                RelayPeerRequest::ListWorkflowNotificationSources {
                    protocol_version: VERSION,
                },
            )
            .await
            .unwrap()
        else {
            panic!("wrong source list")
        };
        self.target
            .store
            .notify(NotificationOperation::Cache {
                owner: "local".into(),
                kernel: self.source_config.daemon_id.clone(),
                sources,
            })
            .unwrap();
    }

    async fn follow(&mut self) {
        let source_id = self.source.source(&self.workflow).source_id;
        let subscription_id = "sub-availability";
        let trigger = self
            .target_runtime
            .owned
            .session_store
            .write()
            .create_agent_notification_trigger(
                &self.target.session,
                "agent",
                "local",
                AgentTriggerNotificationSource::Workflow {
                    source_id: source_id.clone(),
                },
                subscription_id.into(),
                "reviewer".into(),
                None,
                crate::session::AgentTriggerBusyPolicy::Queue,
            )
            .unwrap();
        self.trigger_id = trigger.id().to_owned();
        self.target_runtime
            .subscribe_agent_notification(
                &self.target_config.daemon_id,
                WorkflowNotificationSubscription {
                    subscription_id: subscription_id.into(),
                    source_id,
                    owner_user_id: "local".into(),
                    created_by_user_id: "local".into(),
                    target_kernel_id: self.target_config.daemon_id.clone(),
                    target_kind: WorkflowNotificationTargetKind::Agent,
                    session_id: self.target.session.clone(),
                    workflow_id: String::new(),
                    publication_id: self.trigger_id.clone(),
                    endpoint_id: "agent".into(),
                    queue_id: "agent".into(),
                    source_available: true,
                    source_kernel_id: self.source_config.daemon_id.clone(),
                    agent_id: Some("agent".into()),
                    trigger_id: Some(self.trigger_id.clone()),
                },
            )
            .await
            .unwrap();
    }

    fn listening(&self) -> bool {
        let session = self
            .target_runtime
            .owned
            .session_snapshot(&self.target.session)
            .unwrap();
        match session
            .agent_triggers()
            .iter()
            .find(|t| t.id() == self.trigger_id)
            .unwrap()
            .source()
        {
            AgentTriggerSource::Notification {
                source_available, ..
            } => *source_available,
            other => panic!("not a notification trigger: {other:?}"),
        }
    }

    /// The owner enables or disables the followed source on the source kernel.
    fn set_source_enabled(&self, enabled: bool) {
        self.source.set_source_enabled(&self.workflow, enabled);
    }

    async fn stop_source(&mut self) {
        let (stop, connector) = self.source_connection.take().unwrap();
        stop.send(true).unwrap();
        connector.await.unwrap();
    }

    async fn start_source(&mut self) {
        self.source_connection = Some(
            connect(
                &self.source_router,
                &self.source_runtime,
                &self.source_config,
                &self.url,
            )
            .await,
        );
        registered(&self.registry, &self.source_config.daemon_id).await;
        both_connected(&self.source_runtime, &self.target_runtime).await;
        seed_presence(
            &self.target_runtime,
            &self.target_config,
            &self.source_config.daemon_id,
        )
        .await;
    }

    pub(super) async fn finish(mut self) {
        if let Some((stop, connector)) = self.source_connection.take() {
            stop.send(true).unwrap();
            let _ = connector.await;
        }
        self.target_connection.0.send(true).unwrap();
        let _ = self.target_connection.1.await;
        let _ = self.server_tx.send(());
        let _ = self.server_task.await;
        drop((
            self.source_router,
            self.target_router,
            self.source_runtime,
            self.target_runtime,
        ));
        cleanup(self.source);
        cleanup(self.target);
    }
}

#[test]
fn an_outside_grant_lists_and_follows_a_source_on_its_owners_other_kernel() {
    on_a_big_stack(async {
        let mut drill = Drill::connect().await;
        let source = drill.source.source(&drill.workflow);
        let grant = drill
            .target_runtime
            .insert_access_grant_for_test(&drill.target.session);
        let dispatch = |label: &str, request: LocalDaemonRequest| {
            let router = Arc::clone(&drill.target_router);
            let mut command = KernelCommand::from_local_request(label, None, None, &request);
            command.caller.caller_id = grant.clone();
            command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
            command.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
            async move { router.dispatch(command, request).await }
        };

        let listed = dispatch(
            "outside-remote-sources",
            serde_json::from_value(serde_json::json!({"ListNotificationSources":{}})).unwrap(),
        )
        .await;
        let followed = dispatch(
            "outside-follow-remote-source",
            serde_json::from_value(serde_json::json!({
                "SubscribeEvents":{"targets":[],"sources":[source.source_id]}
            }))
            .unwrap(),
        )
        .await;
        let occurrence = "outside-peer-run";
        drill.source.complete(
            &drill.workflow,
            occurrence,
            None,
            crate::session::WorkflowRunStatus::Completed,
            "review from the source kernel",
        );
        drill
            .source_runtime
            .owned
            .session_store
            .write()
            .restore_session(
                drill
                    .source
                    .sessions
                    .get_session(&drill.source.session)
                    .unwrap(),
            );
        drill
            .source_runtime
            .route_remote_workflow_notifications()
            .await;
        let received = dispatch(
            "outside-read-peer-occurrence",
            serde_json::from_value(serde_json::json!({"ListEvents":{"since":0}})).unwrap(),
        )
        .await;
        drill.finish().await;

        let LocalDaemonResponse::NotificationSources { sources } = listed.unwrap() else {
            panic!("expected a notification source list");
        };
        assert!(
            sources.iter().any(|item| item.source_id == source.source_id
                && item.kernel_id == source.kernel_id
                && item.available),
            "the grant's offers omit the owner's reachable peer source: {sources:?}"
        );
        let LocalDaemonResponse::EventSubscription { subscription } = followed.unwrap() else {
            panic!("expected an event subscription");
        };
        assert!(subscription
            .sources
            .iter()
            .any(|item| item.source_id == source.source_id && item.available));
        let LocalDaemonResponse::EventsListed { events, .. } = received.unwrap() else {
            panic!("expected an outside event batch");
        };
        assert_eq!(events.len(), 1, "{events:?}");
        let event = &events[0];
        assert_eq!(event.kernel, source.kernel_id);
        assert_eq!(event.session_id, source.session_id);
        let crate::local::OutsideEventValue::Notification {
            source_id,
            occurrence_id,
            output,
            ..
        } = &event.value
        else {
            panic!("expected a notification occurrence: {event:?}");
        };
        assert_eq!(source_id, &source.source_id);
        assert_eq!(occurrence_id, occurrence);
        assert_eq!(output.message(), "review from the source kernel");
    });
}

#[test]
fn a_notification_trigger_follows_the_reachability_of_its_source_kernel() {
    on_a_big_stack(reachability_drill());
}

async fn reachability_drill() {
    let mut drill = Drill::start().await;
    drill
        .target_runtime
        .sync_agent_notification_trigger_availability()
        .unwrap();
    assert!(
        drill.listening(),
        "a reachable source leaves the trigger available"
    );

    // The source kernel stops answering. The inventory is not refreshed (it changes every few
    // minutes); the probe alone has to notice, and one lost answer is not enough.
    drill.stop_source().await;
    let t0 = crate::session::unix_epoch_ms();
    drill.target_runtime.probe_notification_sources(t0).await;
    assert!(drill.listening(), "one lost answer changes nothing");
    drill
        .target_runtime
        .probe_notification_sources(t0 + 5_000)
        .await;
    assert!(
        drill.listening(),
        "a source kernel is asked once per interval"
    );
    drill
        .target_runtime
        .probe_notification_sources(t0 + 10_000)
        .await;
    assert!(
        !drill.listening(),
        "the second lost answer marks the source offline within the interval window"
    );

    // The source kernel returns: the next probe brings the trigger back.
    drill.start_source().await;
    drill
        .target_runtime
        .probe_notification_sources(t0 + 20_000)
        .await;
    assert!(
        drill.listening(),
        "an answering source makes the trigger available again"
    );

    // The kernel's own pump claims the probe; it asks nobody until the interval has passed.
    drill
        .target_runtime
        .route_remote_workflow_notifications()
        .await;
    assert!(
        drill
            .target_runtime
            .claim_due_notification_source_probes(crate::session::unix_epoch_ms())
            .is_empty(),
        "the pump started the probe"
    );
    drill.finish().await;
}

// MP-08 / MP-10: a source the owner disables on a kernel that stays online drops out of that
// kernel's list. The kernel keeps being probed while the trigger exists, so enabling the source
// again brings the trigger back without any inventory refresh.
#[test]
fn a_notification_trigger_recovers_when_its_remote_source_is_enabled_again() {
    on_a_big_stack(re_enable_drill());
}

async fn re_enable_drill() {
    let drill = Drill::start().await;
    drill
        .target_runtime
        .sync_agent_notification_trigger_availability()
        .unwrap();
    assert!(drill.listening());

    let t0 = crate::session::unix_epoch_ms();
    drill.set_source_enabled(false);
    drill.target_runtime.probe_notification_sources(t0).await;
    assert!(
        !drill.listening(),
        "a disabled source no longer reaches the trigger"
    );

    drill.set_source_enabled(true);
    drill
        .target_runtime
        .probe_notification_sources(t0 + 10_000)
        .await;
    assert!(
        drill.listening(),
        "the source kernel is still probed, so the enabled source brings the trigger back"
    );
    drill.finish().await;
}

// A kernel at the user-source limit with one live Room lists 1,024 sources plus the Room's own
// owner-action source. The receiving kernel must accept that listing, on refresh and on probe, or
// every cached source of the kernel turns unavailable.
#[test]
fn a_full_source_inventory_with_a_live_room_stays_available_to_the_receiver() {
    on_a_big_stack(full_inventory_drill());
}

async fn full_inventory_drill() {
    let mut drill = Drill::connect().await;
    let live = drill.source.source(&drill.workflow);
    let db = rusqlite::Connection::open(drill.source.root.join("runtime/state.db")).unwrap();
    // An App's event source is live for as long as it is enabled.
    for n in 0..1023 {
        let mut app = live.clone();
        app.kind = crate::local::NotificationSourceKind::AppEvent;
        app.source_id = format!("app-event-{n}");
        app.exit_node_id = format!("app-route-{n}");
        db.execute(
            "INSERT INTO workflow_notification_exit_sources VALUES (?1,?2,?3,?4,?5,?6,1,?7)",
            rusqlite::params![
                app.source_id,
                app.owner_user_id,
                app.kernel_id,
                app.session_id,
                app.workflow_id,
                app.exit_node_id,
                serde_json::to_string(&app).unwrap()
            ],
        )
        .unwrap();
    }
    drill
        .target_runtime
        .refresh_notification_sources_from_inventory("local", true)
        .await
        .unwrap();
    let cached = |drill: &Drill| {
        drill
            .target
            .store
            .notification_cached_sources("local")
            .unwrap()
            .into_iter()
            .filter(|s| s.kernel_id == drill.source_config.daemon_id)
            .collect::<Vec<_>>()
    };
    let listed = cached(&drill);
    // Kernel sources must not consume any of the 1,024 user slots.
    let feeds = listed
        .iter()
        .filter(|s| s.kind == crate::local::NotificationSourceKind::Feed)
        .count();
    assert_eq!(feeds, 1);
    assert_eq!(
        listed.len() - feeds,
        1026,
        "1,024 sources, the Room's own and the person's cards"
    );
    assert!(listed.iter().all(|s| s.available));
    drill.follow().await;

    let t0 = crate::session::unix_epoch_ms();
    drill.target_runtime.probe_notification_sources(t0).await;
    drill
        .target_runtime
        .probe_notification_sources(t0 + 10_000)
        .await;
    assert!(drill.listening(), "two probes of a full inventory");
    assert!(cached(&drill).iter().all(|s| s.available));
    drill.finish().await;
}
