use super::*;
use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
use crate::{app::DaemonApp, config::DaemonConfig, runtime::router::CommandRouter};
use std::sync::Arc;
use tokio::sync::Mutex;
pub(super) fn router(f: &mut Fixture) -> CommandRouter {
    let app = DaemonApp::bootstrap(router_config(f)).unwrap();
    router_on(f, app)
}

/// The fixture's kernel started again on the state the dropped one left.
pub(super) async fn restarted_router(f: &mut Fixture) -> CommandRouter {
    // The fixture lets go of the dropped kernel's store, so the new kernel can own it.
    f.store =
        crate::durable_state::DurableKernelStateStore::open_owned(f.root.join("kernel.sqlite"))
            .unwrap();
    let app = crate::test_support::bootstrap_after_test_owner_exit(router_config(f)).await;
    router_on(f, app)
}

fn router_config(f: &Fixture) -> DaemonConfig {
    // Bootstrap only local kernel services with every mutable root owned by this fixture.
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(f.root.join("runtime/state.db").display().to_string());
    config.user_config_path = f.root.join("runtime/config.toml");
    config = config.with_session_history_root(f.root.join("history"));
    config.user_config.history.operational.path =
        Some(f.root.join("runtime/operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(f.root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(f.root.join("artifacts/index.db").display().to_string());
    config
}

fn router_on(f: &mut Fixture, app: DaemonApp) -> CommandRouter {
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let runtime = router.runtime_state();
    f.store = runtime.owned.durable_state_store.clone();
    for session in f.sessions.list_sessions() {
        for agent in session.agents() {
            runtime.owned.agent_store.restore_agent(agent.clone());
        }
        runtime
            .owned
            .session_store
            .write()
            .restore_session(session.clone());
        f.store
            .persist_workflow_runtime_transition(&session, "notification router fixture")
            .unwrap();
    }
    router
}
fn runtime(f: &mut Fixture) -> KernelRuntimeState {
    router(f).runtime_state()
}
#[test]
fn r6_source_listeners_include_a_consumer_in_another_room() {
    let mut f = Fixture::new();
    let (producer, _, _) = f.workflow("producer");
    let producer_room = f.session.clone();
    let mut consumer = f
        .sessions
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ))
        .unwrap();
    consumer.set_agents(vec![crate::agent::AgentInstance::new(
        "agent",
        "consumer-agent",
        consumer.id(),
        None,
        "dev-stub",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    )]);
    let consumer_room = consumer.id().to_owned();
    f.sessions.restore_session(consumer);
    f.session = consumer_room.clone();
    let (_, _, publication) = f.workflow("consumer");
    f.session = producer_room.clone();
    let runtime = runtime(&mut f);
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: producer_room.clone(),
                    workflow_ref: producer,
                    exit_node_id: "exit-1".into(),
                    enabled: true,
                },
            ),
            "local",
        )
        .unwrap()
    else {
        panic!()
    };
    runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                options: None,
                session_id: consumer_room.clone(),
                source_id: source.source_id.clone(),
                publication_ref: publication,
            }),
            "local",
        )
        .unwrap();
    let list = |room: &str| {
        serde_json::to_value(
            runtime
                .execute_workflow_notification_request(
                    LocalDaemonRequest::ListWorkflowNotifications(
                        ListWorkflowNotificationsRequest {
                            session_id: room.into(),
                        },
                    ),
                    "local",
                )
                .unwrap(),
        )
        .unwrap()
    };
    let producer_inventory = list(&producer_room);
    assert_eq!(
        producer_inventory["WorkflowNotifications"]["subscriptions"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "target bindings stay target scoped"
    );
    let listeners = producer_inventory["WorkflowNotifications"]["listeners"]
        .as_array()
        .expect("source-side inventory is distinct from target-room subscriptions");
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0]["source_id"], source.source_id);
    assert_eq!(listeners[0]["session_id"], consumer_room);
    let target = list(&consumer_room);
    assert_eq!(
        target["WorkflowNotifications"]["subscriptions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        target["WorkflowNotifications"]["listeners"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "the consumer cannot claim another Room's listeners"
    );
    let mut source_room = runtime
        .owned
        .session_store
        .get_session(&producer_room)
        .unwrap();
    source_room.add_member(
        "guest",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    runtime
        .owned
        .session_store
        .write()
        .restore_session(source_room);
    let guest = serde_json::to_value(
        runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                    session_id: producer_room.clone(),
                }),
                "guest",
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        guest["WorkflowNotifications"]["listeners"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "a source-Room guest must not learn about the owner's other Rooms or kernels"
    );
    cleanup(f);
}

#[test]
fn same_kernel_router_queues_ordinary_prompt_and_missing_source_is_visible() {
    let mut f = Fixture::new();
    let (a, _, _) = f.workflow("a");
    let (b, _, bp) = f.workflow("b");
    let runtime = runtime(&mut f);
    let register = LocalDaemonRequest::RegisterWorkflowNotificationSource(
        RegisterWorkflowNotificationSourceRequest {
            session_id: f.session.clone(),
            workflow_ref: a.clone(),
            enabled: true,
            exit_node_id: "exit-1".into(),
        },
    );
    assert!(runtime
        .execute_workflow_notification_request(register.clone(), "another-user")
        .is_err());
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = runtime
        .execute_workflow_notification_request(register, "local")
        .unwrap()
    else {
        panic!()
    };
    let attach =
        LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
            options: None,
            session_id: f.session.clone(),
            source_id: source.source_id,
            publication_ref: bp,
        });
    assert!(runtime
        .execute_workflow_notification_request(attach.clone(), "another-user")
        .is_err());
    runtime
        .execute_workflow_notification_request(attach, "local")
        .unwrap();
    f.complete(
        &a,
        "finished",
        None,
        crate::session::WorkflowRunStatus::Completed,
        "kernel output",
    );
    runtime
        .owned
        .session_store
        .write()
        .restore_session(f.sessions.get_session(&f.session).unwrap());
    let (sessions, _) = runtime.owned.route_workflow_notifications();
    assert!(sessions.contains(&f.session));
    let session = runtime
        .owned
        .session_store
        .read()
        .get_session(&f.session)
        .unwrap();
    assert_eq!(session.workflow_queued_prompts().len(), 1);
    let queued = session.workflow_queued_prompts().front().unwrap();
    assert_eq!(queued.workflow_id(), b);
    assert!(queued.prompt().unwrap().contains("kernel output"));
    assert_eq!(
        queued.source(),
        crate::session::WorkflowQueuedPromptSource::Event
    );
    assert!(matches!(route("one", "two"), NotificationRoute::Peer));
    // Simulate restart at the queue-commit boundary: only durable hot state
    // is used for the next pump, without a source receipt to re-admit.
    let hot = f
        .store
        .load_workflow_hot_states(session.host_daemon_id())
        .unwrap();
    let (_, state) = hot.into_iter().find(|(id, _)| id == &f.session).unwrap();
    assert_eq!(state.workflow_queued_prompts.len(), 1);
    let recovered = runtime
        .owned
        .durable_state_store
        .pending_workflow_dispatch_sessions(session.host_daemon_id(), None, 8)
        .unwrap();
    assert!(
        recovered.contains(&f.session),
        "MP-08 / MP-10: committed receipt must recover its queue handoff"
    );
    // The actual bounded App pump must discover the persisted queue after
    // the source adapter's one-pass dispatch set has disappeared.
    let _blocker = runtime
        .owned
        .workspace_coordinator
        .acquire_worktree_write_claim(
            session.workspace_id(),
            session.worktree_id(),
            &f.session,
            None,
            "notification_handoff_restart",
        )
        .unwrap();
    runtime.fixture_app_event_pass();
    let recovered_session = runtime.owned.session_store.get_session(&f.session).unwrap();
    assert!(recovered_session
        .workflow_runs()
        .iter()
        .any(|run| run.workflow_id() == b));
    let mut transferred = runtime
        .owned
        .session_store
        .read()
        .get_session(&f.session)
        .unwrap();
    transferred.set_owner_user_id("another-user");
    runtime
        .owned
        .session_store
        .write()
        .restore_session(transferred);
    let stored_source = runtime
        .owned
        .durable_state_store
        .notification_inventory("local")
        .unwrap()
        .0
        .remove(0);
    assert!(!source_available(
        &runtime.owned.session_store.read(),
        &stored_source
    ));
    let mut session = runtime
        .owned
        .session_store
        .read()
        .get_session(&f.session)
        .unwrap();
    session.set_owner_user_id("local");
    session.remove_workflow(&a);
    runtime
        .owned
        .session_store
        .write()
        .restore_session(session.clone());
    f.store
        .persist_workflow_runtime_transition(&session, "source deleted")
        .unwrap();
    let LocalDaemonResponse::WorkflowNotifications {
        sources,
        subscriptions,
        ..
    } = runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                session_id: f.session.clone(),
            }),
            "local",
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(
        !sources
            .iter()
            .find(|source| source.kind == crate::local::NotificationSourceKind::WorkflowExit)
            .unwrap()
            .available
    );
    assert!(!subscriptions[0].source_available);
    drop(runtime);
    cleanup(f);
}
// MP-08 / MP-10 / MP-11 (review 914 P1): an attachment made under an external
// access grant ends with that grant; the owner's own attachments survive.
#[tokio::test]
async fn external_grant_notification_subscription_ends_with_its_grant() {
    for end in ["revoke", "expiry", "process_exit", "restart"] {
        let mut f = Fixture::new();
        let (a, _, _) = f.workflow("source");
        let (_, _, granted) = f.workflow("granted-target");
        let (owner_target, _, owned) = f.workflow("owner-target");
        let mut kernel = runtime(&mut f);
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
            .execute_workflow_notification_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: f.session.clone(),
                        workflow_ref: a.clone(),
                        enabled: true,
                        exit_node_id: "exit-1".into(),
                    },
                ),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        let attach = |publication_ref: &str| {
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                options: None,
                session_id: f.session.clone(),
                source_id: source.source_id.clone(),
                publication_ref: publication_ref.into(),
            })
        };
        let grant = kernel.insert_access_grant_for_test(&f.session);
        let external = attach(&granted);
        kernel
            .with_external_command_authority(Some((grant.as_str(), &external)))
            .execute_workflow_notification_command(external.clone(), "local")
            .await
            .unwrap();
        kernel
            .execute_workflow_notification_command(attach(&owned), "local")
            .await
            .unwrap();
        f.complete(
            &a,
            "after-grant-end",
            None,
            crate::session::WorkflowRunStatus::Completed,
            "kernel output",
        );
        kernel
            .owned
            .session_store
            .write()
            .restore_session(f.sessions.get_session(&f.session).unwrap());
        match end {
            "revoke" => {
                kernel
                    .revoke_kernel_access(Some("local"), Some(&grant), "owner")
                    .unwrap();
            }
            "restart" => {
                drop(kernel);
                f.store = crate::durable_state::DurableKernelStateStore::open_owned(
                    f.root.join("kernel.sqlite"),
                )
                .unwrap();
                kernel = runtime(&mut f);
            }
            // Not yet swept: delivery itself must re-check the grant.
            _ => {
                let mut access = kernel.owned.kernel_access.lock().unwrap();
                let live = access.grants.get_mut(&grant).unwrap();
                if end == "expiry" {
                    live.clock.as_mut().unwrap().deadline =
                        std::time::Instant::now() - std::time::Duration::from_millis(1);
                } else {
                    live.holder.start = live.holder.start.wrapping_add(1);
                }
            }
        }
        kernel.owned.route_workflow_notifications();
        let session = kernel.owned.session_store.get_session(&f.session).unwrap();
        let queued = session
            .workflow_queued_prompts()
            .iter()
            .map(|q| q.workflow_id().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            queued,
            vec![owner_target.clone()],
            "{end}: grant-bound delivery"
        );
        kernel.sweep_kernel_access();
        let (_, subscriptions, _) = kernel
            .owned
            .durable_state_store
            .notification_inventory("local")
            .unwrap();
        assert_eq!(
            subscriptions
                .iter()
                .map(|s| s.workflow_id.clone())
                .collect::<Vec<_>>(),
            vec![owner_target.clone()],
            "{end}: only the owner's subscription remains active"
        );
        drop(kernel);
        cleanup(f);
    }
}
// MP-08 / MP-10 / MP-11 (review 914 @c8bf9ce1e P2): an accepted candidate
// selected before its grant is revoked must not reach the target queue.
// Review 5956768683 P2: a workflow endpoint's occurrence held by a pause after acceptance
// reads as delivered again once resume queues it, and the open trace sees the line move.
#[tokio::test]
async fn a_workflow_occurrence_held_by_a_pause_reads_as_delivered_after_resume() {
    let mut f = Fixture::new();
    let (a, _, _) = f.workflow("source");
    let (b, _, bp) = f.workflow("target");
    let kernel = runtime(&mut f);
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: f.session.clone(),
                    workflow_ref: a.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap()
    else {
        panic!()
    };
    kernel
        .execute_workflow_notification_request(
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                options: None,
                session_id: f.session.clone(),
                source_id: source.source_id,
                publication_ref: bp,
            }),
            "local",
        )
        .unwrap();
    f.complete(
        &a,
        "finished",
        None,
        crate::session::WorkflowRunStatus::Completed,
        "kernel output",
    );
    kernel
        .owned
        .session_store
        .write()
        .restore_session(f.sessions.get_session(&f.session).unwrap());
    // Accepted for the workflow endpoint, not yet queued as its prompt.
    let store = kernel.owned.durable_state_store.clone();
    let now = crate::session::unix_epoch_ms();
    let [(subscription, envelope)]: [_; 1] = store
        .notification_candidates(false, now, 8)
        .unwrap()
        .try_into()
        .unwrap();
    let id = subscription.subscription_id.clone();
    store
        .notify(NotificationOperation::Accept {
            subscription,
            envelope,
        })
        .unwrap();
    let pause = |paused| {
        kernel.update_notification_subscription(
            UpdateNotificationSubscriptionRequest {
                subscription_id: id.clone(),
                change: NotificationSubscriptionChange::Paused { paused },
            },
            "local",
        )
    };
    let outcome = || {
        let LocalDaemonResponse::NotificationTrace { lines, .. } =
            kernel.read_notification_trace(&id, "local").unwrap()
        else {
            panic!()
        };
        lines[0].outcome
    };
    let queued = || {
        kernel
            .owned
            .session_store
            .get_session(&f.session)
            .unwrap()
            .workflow_queued_prompts()
            .len()
    };
    pause(true).await.unwrap();
    kernel.owned.route_workflow_notifications();
    assert_eq!((queued(), outcome()), (0, NotificationTraceOutcome::Paused));
    // Retried while paused: still held.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    kernel.owned.route_workflow_notifications();
    assert_eq!((queued(), outcome()), (0, NotificationTraceOutcome::Paused));

    pause(false).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let inbox = kernel.person_inbox_change_sequence();
    kernel.owned.route_workflow_notifications();
    let session = kernel.owned.session_store.get_session(&f.session).unwrap();
    assert_eq!(
        session
            .workflow_queued_prompts()
            .iter()
            .map(|prompt| prompt.workflow_id())
            .collect::<Vec<_>>(),
        vec![b.as_str()],
        "resume queues the held occurrence"
    );
    assert_eq!(outcome(), NotificationTraceOutcome::Delivered);
    assert!(
        kernel.person_inbox_change_sequence() > inbox,
        "an open trace reads the delivered line without polling"
    );
    drop(kernel);
    cleanup(f);
}
#[tokio::test]
async fn revoked_grant_fences_an_already_selected_accepted_notification() {
    let mut f = Fixture::new();
    let (a, _, _) = f.workflow("source");
    let (_, _, granted) = f.workflow("granted-target");
    let kernel = runtime(&mut f);
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: f.session.clone(),
                    workflow_ref: a.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap()
    else {
        panic!()
    };
    let external =
        LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
            options: None,
            session_id: f.session.clone(),
            source_id: source.source_id.clone(),
            publication_ref: granted,
        });
    let grant = kernel.insert_access_grant_for_test(&f.session);
    kernel
        .with_external_command_authority(Some((grant.as_str(), &external)))
        .execute_workflow_notification_command(external.clone(), "local")
        .await
        .unwrap();
    f.complete(
        &a,
        "selected-before-revoke",
        None,
        crate::session::WorkflowRunStatus::Completed,
        "kernel output",
    );
    let store = kernel.owned.durable_state_store.clone();
    let now = crate::session::unix_epoch_ms();
    for (subscription, envelope) in store.notification_candidates(false, now, 8).unwrap() {
        store
            .notify(NotificationOperation::Accept {
                subscription,
                envelope,
            })
            .unwrap();
    }
    let [(sub, env)]: [_; 1] = store
        .notification_candidates(true, now, 8)
        .unwrap()
        .try_into()
        .unwrap();
    let prepared = {
        let mut sessions = kernel.owned.session_store.write();
        PreparedNotification::prepare(&mut sessions, sub.clone(), env).unwrap()
    };
    kernel
        .revoke_kernel_access(Some("local"), Some(&grant), "owner")
        .unwrap();
    let live = kernel.owned.notification_grant_live(&sub);
    let queued = store
        .notify(NotificationOperation::Queue(Box::new(prepared)))
        .is_ok();
    assert_eq!(
        (live, queued),
        (false, false),
        "retired authority must reject even an already prepared queue write"
    );
    let db = rusqlite::Connection::open(f.root.join("runtime/state.db")).unwrap();
    let receipt: (String, Option<String>) = db
        .query_row(
            "SELECT state,queued_prompt_id FROM app_outbox WHERE automation_id=?1",
            [&sub.subscription_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(receipt, ("accepted".into(), None));
    drop(db);
    drop(kernel);
    cleanup(f);
}
#[tokio::test]
async fn a02_security_g11_retained_workflow_run_without_live_registration_is_reconciled() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    for status in [
        crate::session::WorkflowRunStatus::Completed,
        crate::session::WorkflowRunStatus::Failed,
        crate::session::WorkflowRunStatus::Stopped,
    ] {
        let mut f = Fixture::new();
        let (workflow, _, _) = f.workflow("g11");
        let runtime = runtime(&mut f);
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        let now = crate::session::unix_epoch_ms();
        f.store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: f.session.clone(),
                agent: "agent".into(),
                prompt: "g11-retained".into(),
                run: Some("fixture-provider".into()),
                now,
            })
            .unwrap();
        f.store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: f.session.clone(),
                agent: "agent".into(),
                prompt: "g11-retained".into(),
                run: Some("fixture-provider".into()),
                id: "g11-workflow".into(),
                kind: "workflow_run".into(),
                resource: Some("completed-run".into()),
                now,
            })
            .unwrap();
        f.store
            .agent_lifecycle(Operation::DispatchReceipt {
                id: "g11-workflow".into(),
                accepted: true,
                resource: Some("completed-run".into()),
            })
            .unwrap();
        // Retained pre-fix workflow_run rows had no live completion registration.
        for reg in f.store.agent_registrations("g11-retained").unwrap() {
            f.store
                .agent_lifecycle(Operation::Unsubscribe {
                    task: "g11-retained".into(),
                    prompt: "g11-retained".into(),
                    registration: reg.id,
                })
                .unwrap();
        }
        f.store
            .agent_lifecycle(Operation::Block {
                task: "g11-retained".into(),
                prompt: "g11-retained".into(),
                reason: "reconcile missing workflow completion".into(),
            })
            .unwrap();
        f.complete(&workflow, "completed-run", None, status, "fixture output");
        runtime
            .owned
            .session_store
            .write()
            .restore_session(f.sessions.get_session(&f.session).unwrap());
        runtime.sweep_agent_lifecycle().await.unwrap();
        let task = f
            .store
            .agent_tasks(Some(&f.session), Some("agent"))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == "g11-retained")
            .unwrap();
        assert_ne!(
            task.obligations[0].status, "open",
            "MP-08 / MP-10 / MP-11 G11: terminal actual workflow_run obligation must be reconciled"
        );
        assert_eq!(
            task.state,
            ExecutionState::Blocked,
            "explicit owner block remains authoritative"
        );
        drop(runtime);
        cleanup(f);
    }
}
/// A01-S01: an agent starts a run while its workflow is busy, so the run is
/// admitted as a queued prompt and the obligation names the queue item. The
/// sweep keeps it open while queued and settles it from the promoted run.
#[tokio::test]
async fn a01_workflow_run_obligation_follows_its_queued_prompt() {
    use crate::durable_state::agent_lifecycle::Operation;
    let mut f = Fixture::new();
    let (workflow, endpoint, _) = f.workflow("a01-queued");
    let queued = f
        .sessions
        .enqueue_workflow_prompt(
            &f.session,
            &workflow,
            &endpoint,
            Some("build and review".into()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .unwrap()
        .id()
        .to_string();
    f.persist();
    let runtime = runtime(&mut f);
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
    let now = crate::session::unix_epoch_ms();
    f.store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.session.clone(),
            agent: "agent".into(),
            prompt: "a01-starter".into(),
            run: Some("fixture-provider".into()),
            now,
        })
        .unwrap();
    f.store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: f.session.clone(),
            agent: "agent".into(),
            prompt: "a01-starter".into(),
            run: Some("fixture-provider".into()),
            id: "a01-workflow".into(),
            kind: "workflow_run".into(),
            resource: Some("workflow".into()),
            now,
        })
        .unwrap();
    f.store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "a01-workflow".into(),
            accepted: true,
            resource: Some(queued.clone()),
        })
        .unwrap();
    let obligation = |f: &Fixture| {
        f.store
            .agent_tasks(Some(&f.session), Some("agent"))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == "a01-starter")
            .unwrap()
            .obligations[0]
            .status
            .clone()
    };
    runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(obligation(&f), "open", "a queued run is not a failed run");

    let mut session = f.sessions.get_session(&f.session).unwrap();
    session.remove_queued_workflow_prompt(&queued).unwrap();
    f.sessions.restore_session(session);
    f.complete(
        &workflow,
        "promoted-run",
        Some(&queued),
        crate::session::WorkflowRunStatus::Completed,
        "built and reviewed",
    );
    runtime
        .owned
        .session_store
        .write()
        .restore_session(f.sessions.get_session(&f.session).unwrap());
    runtime.sweep_agent_lifecycle().await.unwrap();
    let status = obligation(&f);
    assert!(
        !matches!(status.as_str(), "open" | "failed"),
        "the promoted run's success settles the obligation: {status}"
    );
    drop(runtime);
    cleanup(f);
}
#[test]
fn a02_security_g11_workflow_child_binds_only_the_invoking_task() {
    use crate::durable_state::agent_lifecycle::Operation;
    let mut f = Fixture::new();
    let runtime = runtime(&mut f);
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
    for (parent, workflow_run) in [("parent", "invoked-run"), ("peer", "other-run")] {
        f.store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: f.session.clone(),
                agent: parent.into(),
                prompt: parent.into(),
                run: Some("parent-provider".into()),
                now: 1,
            })
            .unwrap();
        for (kind, resource) in [("delegate", "agent"), ("workflow_run", workflow_run)] {
            let id = format!("{parent}-{kind}");
            f.store
                .agent_lifecycle(Operation::RegisterObligation {
                    owner: "local".into(),
                    room: f.session.clone(),
                    agent: parent.into(),
                    prompt: parent.into(),
                    run: Some("parent-provider".into()),
                    id: id.clone(),
                    kind: kind.into(),
                    resource: Some(resource.into()),
                    now: 1,
                })
                .unwrap();
            f.store
                .agent_lifecycle(Operation::DispatchReceipt {
                    id,
                    accepted: true,
                    resource: Some(resource.into()),
                })
                .unwrap();
        }
    }
    let old = crate::session::PromptQueueItem::new(
        "old-child",
        "user-attachment",
        "agent",
        "unrelated peer review",
        crate::session::PromptStatus::Running,
    );
    runtime
        .owned
        .settle_agent_task(&f.session, "agent", &old, "fixture-provider", false)
        .unwrap();
    assert!(
        f.store
            .agent_tasks(Some(&f.session), Some("parent"))
            .unwrap()[0]
            .obligations[0]
            .completion_task_id
            .is_none(),
        "unrelated first child task cannot bind a delegation"
    );
    let prompt = crate::session::PromptQueueItem::new(
        "workflow-child",
        "workflow-attachment",
        "agent",
        "invoked workflow review",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context("invoked-run", "node");
    runtime
        .owned
        .settle_agent_task(&f.session, "agent", &prompt, "fixture-provider", false)
        .unwrap();
    let parent = f
        .store
        .agent_tasks(Some(&f.session), Some("parent"))
        .unwrap()
        .remove(0);
    assert_eq!(
        parent.obligations[0].completion_task_id.as_deref(),
        Some("workflow-child"),
        "MP-08 / MP-10 / MP-11 G11: accepted workflow invocation must bind its exact child task"
    );
    let peer = f
        .store
        .agent_tasks(Some(&f.session), Some("peer"))
        .unwrap()
        .remove(0);
    assert!(
        peer.obligations[0].completion_task_id.is_none(),
        "another parent invocation cannot consume this child result"
    );
    drop(runtime);
    cleanup(f);
}

#[test]
fn software_updates_workflow_attach_applies_security_only_from_the_first_delivery() {
    use crate::session::{RuntimeProject, RuntimeProjectKind};
    use serde_json::json;
    let mut f = Fixture::new();
    let (_, _, publication) = f.workflow("notify");
    let state = runtime(&mut f);
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    state.owned.session_store.restore_projects(vec![project]);
    let source = state
        .owned
        .software_updates_source("local", "garden")
        .unwrap();
    let request = |security: serde_json::Value| {
        serde_json::from_value::<LocalDaemonRequest>(json!({
            "AttachWorkflowNotification": {
                "session_id": f.session,
                "source_id": source.source_id,
                "publication_ref": publication,
                "options": [{"name": "security", "value": security}]
            }
        }))
        .expect("workflow attachments accept declared choices")
    };
    assert!(state
        .execute_workflow_notification_request(request(json!("true")), "local")
        .is_err());
    assert!(f
        .store
        .notification_subscriptions("local")
        .unwrap()
        .is_empty());
    let LocalDaemonResponse::WorkflowNotificationAttached { subscription } = state
        .execute_workflow_notification_request(request(json!(true)), "local")
        .unwrap()
    else {
        panic!("expected an attached workflow")
    };
    std::fs::write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let release =
        json!({"kind":"release","ecosystem":"npm","package":"pine-kit","versions":["2.4.1"]});
    let warning = json!({"kind":"advisory","id":"DEMO-1","modified":"2027-01-01T10:00:00Z",
        "affected":[{"package":{"ecosystem":"npm","name":"pine-kit"},"range":"< 2.4.1"}]});
    state
        .owned
        .apply_software_updates("local", &[release, warning])
        .unwrap();
    let pending = f.candidates(false);
    assert_eq!(pending.len(), 2);
    for (sub, envelope) in pending {
        assert_eq!(sub.subscription_id, subscription.subscription_id);
        f.store
            .notify(
                crate::durable_state::workflow_notifications::NotificationOperation::Accept {
                    subscription: sub,
                    envelope,
                },
            )
            .unwrap();
    }
    let deliveries = f.candidates(true);
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].1.output.data()["security"], true);
    drop(state);
    cleanup(f);
}

#[test]
fn software_updates_routes_follow_the_owner_and_last_subscription() {
    use crate::durable_state::workflow_notifications::NotificationOperation;
    use crate::session::{RuntimeProject, RuntimeProjectKind};
    use chariox_event_protocol::{
        AegsConnectionStatus, AegsConnectionSummary, EventDeliveryEnvelope,
    };
    use serde_json::json;

    let mut f = Fixture::new();
    let (_, _, publication) = f.workflow("notify");
    let state = runtime(&mut f);
    let home = "test-kernel";
    let env = "default";
    let generator = "dev.chariox.upstream-watch";
    let routes = |kernel: &str, environment: &str| {
        state
            .event_delivery_resumes(kernel, environment)
            .unwrap()
            .remove(0)
            .routes
    };
    let connect = |user: &str, id: &str, generator_id: &str| {
        state
            .event_connection_registry()
            .upsert(
                user,
                id,
                AegsConnectionSummary {
                    generator_id: generator_id.into(),
                    connection_id: id.into(),
                    status: AegsConnectionStatus::Ready,
                    metadata: json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();
    };
    connect("guest", "foreign", generator);
    connect("local", "other", "dev.chariox.other");
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    state.owned.session_store.restore_projects(vec![project]);
    let source = state
        .owned
        .software_updates_source("local", "garden")
        .unwrap();
    assert!(routes(home, env).is_empty());
    let request = serde_json::from_value::<LocalDaemonRequest>(json!({
        "AttachWorkflowNotification": {
            "session_id": f.session, "source_id": source.source_id, "publication_ref": publication,
            "options": [{"name": "security", "value": true}]
        }
    }))
    .unwrap();
    let LocalDaemonResponse::WorkflowNotificationAttached { subscription } = state
        .execute_workflow_notification_request(request, "local")
        .unwrap()
    else {
        panic!("expected an attached workflow")
    };
    assert!(
        routes(home, env).is_empty(),
        "no connection of the right owner and generator"
    );
    connect("local", "public-owner", generator);
    let sets = state
        .event_generator_subscription_claims(home, env)
        .unwrap();
    let claims = |owner: &str| sets.iter().find(|(k, _)| k.owner_id == owner).unwrap().1;
    assert!(claims("foreign").is_empty());
    assert!(claims("other").is_empty());
    let mut names: Vec<_> = claims("public-owner")
        .iter()
        .map(|c| c.event_type.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["advisory.published", "advisory.updated", "updates.hour"]
    );
    let active = routes(home, env);
    assert_eq!(active.len(), 3);
    for claim in claims("public-owner") {
        assert_eq!(claim.generator_id, generator);
        assert_eq!(claim.connection_id, "public-owner");
        assert_eq!(claim.connection_scope, "public-upstreams");
        assert_eq!(claim.event_type_version, 2);
        assert_eq!(claim.filter, json!({}));
        assert!(claim.active);
        claim.validate().unwrap();
        assert!(active.iter().any(|r| r.binding_id == claim.binding_id
            && r.event_interest_key == claim.event_interest_key));
        for other in [routes("other", env), routes(home, "another")] {
            assert!(other.iter().all(|r| r.binding_id != claim.binding_id));
        }
    }
    std::fs::write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    assert_eq!(state.active_event_route_count(), 3);
    let alert = claims("public-owner")
        .iter()
        .find(|c| c.event_type == "advisory.published")
        .unwrap();
    let warning = EventDeliveryEnvelope {
        delivery_id: "one".into(),
        binding_id: alert.binding_id.clone(),
        event_type: alert.event_type.clone(),
        event_type_version: 2,
        occurrence_id: "warning:demo".into(),
        occurred_at: "2027-01-01T10:00:00Z".into(),
        prompt: "Software updates".into(),
        data: Some(
            json!({"kind":"advisory","id":"DEMO-1","modified":"2027-01-01T10:00:00Z",
            "source":"ghsa","revision":"r1","occurrence_id":"warning:demo","occurred_at":"2027-01-01T10:00:00Z",
            "packages":["pine-kit"],"ecosystems":["npm"],"repositories":[],
            "affected":[{"package":{"ecosystem":"npm","name":"pine-kit"},"range":"< 2.4.1"}]}),
        ),
        artifacts: vec![],
        metadata: json!({}),
        reply_context: None,
        expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
    };
    let hourly = claims("public-owner")
        .iter()
        .find(|c| c.event_type == "updates.hour")
        .unwrap();
    let mut notice = warning.clone();
    notice.binding_id = hourly.binding_id.clone();
    notice.event_type = hourly.event_type.clone();
    state
        .accept_event_delivery(notice.clone(), home, env)
        .unwrap();
    assert_eq!(f.store.announced_software_hour("local").unwrap(), None);
    for hour in [100, 102, 101, 102] {
        notice.occurrence_id = format!("hour:{hour}");
        notice.data = Some(json!({"hour":hour,"count":3,"sha256":"a".repeat(64)}));
        state
            .accept_event_delivery(notice.clone(), home, env)
            .unwrap();
    }
    assert_eq!(f.store.announced_software_hour("local").unwrap(), Some(102));
    assert_eq!(f.store.announced_software_hour("guest").unwrap(), None);
    let mut wrong_type = warning.clone();
    wrong_type.event_type = "advisory.updated".into();
    let mut wrong_version = warning.clone();
    wrong_version.event_type_version = 1;
    for delivery in [wrong_type, wrong_version] {
        state.accept_event_delivery(delivery, home, env).unwrap();
    }
    state
        .accept_event_delivery(warning.clone(), "other", env)
        .unwrap();
    assert!(f.candidates(false).is_empty());
    for _ in 0..2 {
        state
            .accept_event_delivery(warning.clone(), home, env)
            .unwrap();
    }
    assert_eq!(f.candidates(false).len(), 1);
    state
        .event_connection_registry()
        .mark_status(
            "local",
            "public-owner",
            crate::local::EventConnectionStatus::Revoked,
        )
        .unwrap();
    assert!(routes(home, env).is_empty());
    notice.occurrence_id = "hour:103".into();
    notice.data = Some(json!({"hour":103,"count":1,"sha256":"b".repeat(64)}));
    state.accept_event_delivery(notice, home, env).unwrap();
    assert_eq!(f.store.announced_software_hour("local").unwrap(), Some(102));
    connect("local", "new-public-owner", generator);
    assert_eq!(routes(home, env).len(), 3);
    f.store
        .notify(NotificationOperation::Detach {
            subscription_id: subscription.subscription_id,
            owner: subscription.owner_user_id,
            kernel: subscription.target_kernel_id,
        })
        .unwrap();
    assert!(routes(home, env).is_empty());
    assert!(state
        .event_generator_subscription_claims(home, env)
        .unwrap()
        .values()
        .all(Vec::is_empty));
    drop(state);
    cleanup(f);
}

mod feed_connection;
