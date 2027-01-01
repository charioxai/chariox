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

#[tokio::test]
async fn row_3395_notification_sources_order_names_ended_rooms_and_agent_parity() {
    let mut f = Fixture::new();
    let (live_wf, _, live_pub) = f.workflow("review-new-library-versions");
    let live_room = f.session.clone();
    // Create three extra Rooms: one unsubscribed ended Room, one subscribed ended Room,
    // and one live sibling Room to check Room title scoping.
    let mk_room = |f: &mut Fixture, alias: &str, agent_id: &str| {
        let mut s = f
            .sessions
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .unwrap();
        s.set_alias(Some(alias.into()));
        s.set_agents(vec![crate::agent::AgentInstance::new(
            "agent",
            agent_id,
            s.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )]);
        let id = s.id().to_owned();
        f.sessions.restore_session(s);
        id
    };
    let ended_room_id = mk_room(&mut f, "Old Room", "ended-agent");
    f.session = ended_room_id.clone();
    let (ended_wf, _, _) = f.workflow("stale-workflow");
    let sub_ended_room_id = mk_room(&mut f, "Retired Room", "retired-agent");
    f.session = sub_ended_room_id.clone();
    let (sub_ended_wf, _, _) = f.workflow("subscribed-old-wf");
    let other_live_room_id = mk_room(&mut f, "Releases", "releases-agent");
    f.session = other_live_room_id.clone();
    let (other_live_wf, _, _) = f.workflow("release-notes");
    f.session = live_room.clone();
    let mut live_sess = f.sessions.get_session(&live_room).unwrap();
    live_sess.set_alias(Some("Garden".into()));
    let agent = live_sess.agents()[0].clone();
    f.sessions.restore_session(live_sess);

    let mut cfg = router_config(&f);
    cfg.machine_name_for_tests = Some("Orchard".into());
    cfg.room_agent_tools = true;
    let app = DaemonApp::bootstrap(cfg).unwrap();
    let router = router_on(&mut f, app);
    let runtime = router.runtime_state();

    // Register an App installation with a signed icon and an AppEvent source so we verify
    // icon enrichment + room_title workspace fallback alongside ended-Room exclusion.
    let gh_icon = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'><circle cx='8' cy='8' r='6'/></svg>";
    let crate::durable_state::apps::AppRegistryOutcome::Update(staged) = runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "local",
            crate::durable_state::apps::AppRegistryMutation::CreateAndStage {
                installation_id: "inst-github".into(),
                release: chariox_app_runtime::installation::ReleaseMetadata {
                    app_id: "com.chariox.github".into(),
                    version: "1.0.0".into(),
                    publisher_id: "com.chariox".into(),
                    package_digest: format!("sha256:{:064x}", 1),
                    schema_version: 2,
                    capabilities_digest: format!("sha256:{:064x}", 2),
                    catalog_digest: format!("sha256:{:064x}", 3),
                    view_digest: format!("sha256:{:064x}", 4),
                    display_name: Some("GitHub".into()),
                    icon: Some(gh_icon.into()),
                    window_mode: None,
                    links: Vec::new(),
                    has_view: true,
                },
                now_ms: 1,
            },
        )
        .unwrap()
    else {
        panic!("expected staged app installation");
    };
    runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "local",
            crate::durable_state::apps::AppRegistryMutation::Decide {
                token: staged.token.clone(),
                decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                    approval: chariox_app_runtime::installation::CapabilityApproval {
                        decision_id: "row3395".into(),
                        authority_ref: "row3395".into(),
                    },
                },
                now_ms: 2,
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "local",
            crate::durable_state::apps::AppRegistryMutation::Quiesce {
                token: staged.token.clone(),
                now_ms: 3,
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "local",
            crate::durable_state::apps::AppRegistryMutation::MarkPrepared {
                token: staged.token.clone(),
                now_ms: 4,
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "local",
            crate::durable_state::apps::AppRegistryMutation::Commit {
                token: staged.token,
                now_ms: 5,
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::Register(SourceAdmission {
            source: WorkflowNotificationSource {
                kind: NotificationSourceKind::AppEvent,
                source_id: "app_github_pr".into(),
                owner_user_id: "local".into(),
                kernel_id: runtime.owned.config_projection.snapshot().daemon_id,
                session_id: "inst-github".into(),
                workflow_id: "route-gh".into(),
                exit_node_id: "pr_opened".into(),
                enabled: true,
                available: true,
                name: "pr_opened".into(),
                exit_ordinal: 0,
                display_name: "GitHub · Pull request opened".into(),
                options: Vec::new(),
            },
            workflow_json: "{}".into(),
        }))
        .unwrap();

    // Register both workflow exits through the real request path, then end the second Room.
    runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: f.session.clone(),
                    workflow_ref: live_wf.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap();
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered {
        source: ended_source,
    } = runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: ended_room_id.clone(),
                    workflow_ref: ended_wf.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap()
    else {
        panic!("expected WorkflowNotificationSourceRegistered");
    };
    let ended_source_id = ended_source.source_id;
    let LocalDaemonResponse::WorkflowNotificationSourceRegistered {
        source: sub_ended_source,
    } = runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: sub_ended_room_id.clone(),
                    workflow_ref: sub_ended_wf.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap()
    else {
        panic!("expected WorkflowNotificationSourceRegistered");
    };
    let sub_ended_source_id = sub_ended_source.source_id;
    runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::RegisterWorkflowNotificationSource(
                RegisterWorkflowNotificationSourceRequest {
                    session_id: other_live_room_id.clone(),
                    workflow_ref: other_live_wf.clone(),
                    enabled: true,
                    exit_node_id: "exit-1".into(),
                },
            ),
            "local",
        )
        .unwrap();
    // Subscribe live_room's workflow endpoint to sub_ended_source_id BEFORE ending sub_ended_room_id.
    runtime
        .execute_workflow_notification_request(
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                session_id: live_room.clone(),
                source_id: sub_ended_source_id.clone(),
                publication_ref: live_pub.clone(),
            }),
            "local",
        )
        .unwrap();
    {
        let mut sessions = runtime.owned.session_store.write();
        for id in [&ended_room_id, &sub_ended_room_id] {
            let mut ended_sess = sessions.get_session(id).unwrap();
            assert!(ended_sess.transition_to(crate::session::SessionStatus::Ended));
            sessions.restore_session(ended_sess);
        }
    }
    let (stored, _, _) = runtime
        .owned
        .durable_state_store
        .notification_inventory("local")
        .unwrap();
    runtime
        .owned
        .ensure_person_cards_notification_source("local", &stored)
        .unwrap();
    runtime
        .owned
        .ensure_kernel_presence_notification_source("local", &stored)
        .unwrap();

    // Cache one offline peer ("Cedar") and one online peer ("Willow") — offline cached first on purpose.
    let offline_peer = "kernel-offline-cedar".to_owned();
    let online_peer = "kernel-online-willow".to_owned();
    runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::Cache {
            owner: "local".into(),
            kernel: offline_peer.clone(),
            sources: vec![WorkflowNotificationSourceSummary {
                kind: NotificationSourceKind::PersonCards,
                source_id: "person_cards_cedar".into(),
                kernel_id: offline_peer.clone(),
                session_id: offline_peer.clone(),
                workflow_id: "person_cards".into(),
                exit_node_id: "event".into(),
                exit_ordinal: 0,
                name: "person_cards".into(),
                display_name: "Cards that need you".into(),
                available: false,
                options: Vec::new(),
                machine_name: Some("Cedar".into()),
                room_title: None,
                icon: None,
            }],
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::Cache {
            owner: "local".into(),
            kernel: online_peer.clone(),
            sources: vec![
                WorkflowNotificationSourceSummary {
                    kind: NotificationSourceKind::AppEvent,
                    source_id: "app_mail_willow".into(),
                    kernel_id: online_peer.clone(),
                    session_id: "inst-mail".into(),
                    workflow_id: "route-mail".into(),
                    exit_node_id: "new_message".into(),
                    exit_ordinal: 0,
                    name: "new_message".into(),
                    display_name: "Mail · New message".into(),
                    available: true,
                    options: Vec::new(),
                    machine_name: Some("Willow".into()),
                    room_title: None,
                    icon: Some(gh_icon.into()),
                },
                WorkflowNotificationSourceSummary {
                    kind: NotificationSourceKind::Device,
                    source_id: "device_willow".into(),
                    kernel_id: online_peer.clone(),
                    session_id: online_peer.clone(),
                    workflow_id: "device".into(),
                    exit_node_id: "event".into(),
                    exit_ordinal: 0,
                    name: "Device events".into(),
                    display_name: "Device events".into(),
                    available: true,
                    options: Vec::new(),
                    machine_name: Some("Willow".into()),
                    room_title: None,
                    icon: None,
                },
            ],
        })
        .unwrap();

    // ListWorkflowNotifications: unsubscribed ended Room excluded, subscribed ended Room kept
    // unavailable with its display name, Workflows before Machines, online before offline.
    let list_req =
        LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
            session_id: f.session.clone(),
        });
    let LocalDaemonResponse::WorkflowNotifications {
        sources,
        subscriptions,
        ..
    } = runtime
        .execute_workflow_notification_request(list_req.clone(), "local")
        .unwrap()
    else {
        panic!("expected WorkflowNotifications");
    };
    assert!(
        !sources.iter().any(|s| s.source_id == ended_source_id),
        "unsubscribed workflows of ended Rooms must not be listed: {sources:?}"
    );
    let sub_ended = sources
        .iter()
        .find(|s| s.source_id == sub_ended_source_id)
        .expect("subscribed ended-Room workflow must stay named for existing bindings");
    assert_eq!(sub_ended.display_name, "subscribed-old-wf");
    assert!(!sub_ended.available);
    assert!(
        subscriptions
            .iter()
            .any(|s| s.source_id == sub_ended_source_id && !s.source_available),
        "existing subscription to ended Room must be marked unavailable: {subscriptions:?}"
    );
    let other_live = sources
        .iter()
        .find(|s| s.display_name == "release-notes")
        .expect("sibling live Room workflow present for owner");
    assert_eq!(other_live.room_title.as_deref(), Some("Releases"));

    // A non-owner grant sees room_title only for the requested Room, not sibling Rooms.
    let grant = runtime.insert_access_grant_for_test(&live_room);
    let LocalDaemonResponse::WorkflowNotifications {
        sources: granted_sources,
        ..
    } = runtime
        .with_external_command_authority(Some((grant.as_str(), &list_req)))
        .execute_workflow_notification_request(list_req, "local")
        .unwrap()
    else {
        panic!("expected WorkflowNotifications for grant");
    };
    let granted_own = granted_sources
        .iter()
        .find(|s| s.display_name == "review-new-library-versions")
        .expect("own Room workflow visible to grant");
    assert_eq!(granted_own.room_title.as_deref(), Some("Garden"));
    let granted_other = granted_sources
        .iter()
        .find(|s| s.display_name == "release-notes")
        .expect("home kernel workflow visible to grant");
    assert_eq!(
        granted_other.room_title, None,
        "room_title must be omitted for other Rooms outside owner scope"
    );

    let app_pos = sources
        .iter()
        .position(|s| s.source_id == "app_github_pr")
        .expect("app event source present");
    assert_eq!(
        sources[app_pos].icon.as_deref(),
        Some(gh_icon),
        "installed App icon must be attached to AppEvent summaries"
    );
    // Installed App name must match across installation projection (person list) and agent list.
    let installed_github = runtime
        .owned
        .durable_state_store
        .get_app_installation("local", "inst-github")
        .unwrap();
    let agent_app_name =
        crate::runtime::state::tool_dispatch::notification::installed_app_display_name(
            &installed_github,
        );
    let projected_github =
        crate::runtime::app_control::projection::installation(installed_github.clone());
    let person_app_name = projected_github
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&projected_github.app_id)
        .to_owned();
    assert_eq!(person_app_name, "GitHub");
    assert_eq!(
        agent_app_name, person_app_name,
        "installed App display name must match in person and agent lists"
    );
    let mut unnamed_github = installed_github;
    if let Some(active) = unnamed_github.active.as_mut() {
        active.release.display_name = None;
    }
    let projected_unnamed =
        crate::runtime::app_control::projection::installation(unnamed_github.clone());
    assert_eq!(
        crate::runtime::state::tool_dispatch::notification::installed_app_display_name(
            &unnamed_github
        ),
        projected_unnamed
            .display_name
            .as_deref()
            .unwrap_or(&projected_unnamed.app_id),
        "fallback to app_id must also match in person and agent lists"
    );
    assert_eq!(
        sources[app_pos].display_name,
        "GitHub · Pull request opened"
    );
    let wf_pos = sources
        .iter()
        .position(|s| s.display_name == "review-new-library-versions")
        .expect("live workflow present");
    assert_eq!(sources[wf_pos].room_title.as_deref(), Some("Garden"));
    assert_eq!(sources[wf_pos].machine_name.as_deref(), Some("Orchard"));
    let willow_pos = sources
        .iter()
        .position(|s| s.source_id == "device_willow")
        .expect("online peer machine source present");
    let cedar_pos = sources
        .iter()
        .position(|s| s.source_id == "person_cards_cedar")
        .expect("offline peer machine source present");
    assert!(
        app_pos < wf_pos && wf_pos < willow_pos && willow_pos < cedar_pos,
        "expected Apps before Workflows before online Machines before offline Machines: app={app_pos} wf={wf_pos} willow={willow_pos} cedar={cedar_pos}"
    );

    // Agent tool chariox.notification_sources must return the same groups (Apps, Workflows, Machines),
    // with machines grouped and online before offline, and no ended-Room workflow.
    let session = runtime
        .owned
        .session_store
        .read()
        .get_session(&f.session)
        .unwrap();
    runtime.owned.agent_store.restore_agent(agent.clone());
    let run = runtime
        .owned
        .provider_store
        .launch_run_detached(
            crate::provider::LaunchProviderRequest::new(
                &f.session,
                "dev-stub",
                "dev-stub",
                "default",
                "room-model",
            )
            .with_agent_id(agent.id())
            .with_owner_user_id(agent.owner_user_id()),
        )
        .unwrap();
    let tool_out = runtime
        .with_room_provider_origin(Some(agent.id()), Some(run.id()))
        .dispatch_notification_tool(
            &session,
            &agent,
            crate::transport::runtime_tools::NOTIFICATION_SOURCES,
            serde_json::json!({}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        tool_out["groups"],
        serde_json::json!(["Apps", "Workflows", "Machines"]),
        "agent tool must omit Feeds when none exist and keep canonical group order: {tool_out}"
    );
    assert!(
        tool_out.get("feeds").is_none(),
        "agent tool must omit feeds array when none exist: {tool_out}"
    );
    let with_feed =
        crate::runtime::state::tool_dispatch::notification::notification_sources_payload(
            vec![serde_json::json!({
                "kind": "feed",
                "display_name": "Software updates",
                "available": true,
            })],
            tool_out["apps"].as_array().cloned().unwrap_or_default(),
            tool_out["workflows"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            tool_out["machines"].as_array().cloned().unwrap_or_default(),
        );
    assert_eq!(
        with_feed["groups"],
        serde_json::json!(["Feeds", "Apps", "Workflows", "Machines"]),
        "agent tool must place Feeds first as soon as a feed exists: {with_feed}"
    );
    assert_eq!(with_feed["feeds"].as_array().map(Vec::len), Some(1));
    let agent_apps = tool_out["apps"].as_array().unwrap();
    assert!(
        agent_apps
            .iter()
            .any(|a| a["display_name"] == "Mail · New message" && a["machine_name"] == "Willow"),
        "agent list must expose App events with matching display names: {agent_apps:?}"
    );
    let machines = tool_out["machines"]
        .as_array()
        .expect("agent tool must group machine sources under machines");
    assert!(
        machines.iter().any(|m| m["machine_name"] == "Orchard"),
        "home machine must appear by name Orchard: {machines:?}"
    );
    assert_eq!(
        machines.last().and_then(|m| m["available"].as_bool()),
        Some(false),
        "offline machine must appear at the end of machines: {machines:?}"
    );
    let workflows = tool_out["workflows"].as_array().unwrap();
    assert!(
        !workflows
            .iter()
            .any(|w| w["source"]["workflow"]["source_id"] == ended_source_id),
        "ended Room workflow must not appear in agent tool: {workflows:?}"
    );
    assert!(
        !workflows
            .iter()
            .any(|w| w["display_name"] == "Cards that need you"
                || w["display_name"] == "Device events"),
        "machine sources must not be mixed into workflows: {workflows:?}"
    );

    drop((router, runtime));
    cleanup(f);
}
