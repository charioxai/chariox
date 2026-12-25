use super::*;
use crate::config::DaemonConfig;
use crate::managed_bootstrap::ManagedKernelContextPlan;
use crate::managed_context::owner_managed::*;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::transport::relay_client::RelayClientState;
use chariox_kernel_base::managed_context::outbound_service::create_private_directory;
use chariox_kernel_base::managed_context::outbound_service::ArtifactRootCleanup;
use chariox_kernel_base::managed_context::outbound_service::ManagedContextOutboundOperationPhase;
use chariox_kernel_base::managed_context::outbound_service::ManagedContextOutboundOperationStore;
use chariox_kernel_base::managed_context::outbound_service::ManagedContextTransferTarget;
use chariox_kernel_base::managed_context::outbound_service::ManagedContextTransferTicket;
use chariox_kernel_base::managed_context::outbound_service::BULK_TRANSFER_SLOTS;
use chariox_kernel_base::managed_context::outbound_service::MAX_OUTBOUND_OPERATIONS;
use std::fs;
use std::sync::Arc;
use tokio::sync::RwLock;

fn write_owner_metadata(store: &ManagedContextOutboundOperationStore, context_id: &str) {
    write_owner_metadata_for_ticket(
        store,
        super::super::test_artifact_helpers::persisted_test_ticket(context_id),
    );
}

fn write_owner_metadata_for_ticket(
    store: &ManagedContextOutboundOperationStore,
    ticket: ManagedContextTransferTicket,
) {
    let context_id = ticket.context_plan.context_id().to_owned();
    let plan = ticket.context_plan.package_binding();
    let saved = PersistedOwnerTicket {
        account_id: "account".into(),
        user_id: "owner".into(),
        ticket,
        consumption_attempted: Some(false),
    };
    let bytes = serde_json::to_vec(&saved).unwrap();
    let parent = store.status_parent().unwrap();
    for name in [
        format!("{context_id}-owner.json"),
        format!(
            "owner-{}.json",
            plan.plan_digest.trim_start_matches("sha256:")
        ),
    ] {
        crate::config::write_private_file(&parent.join(name), &bytes).unwrap();
    }
}

#[test]
fn mp08_mp11_durable_terminal_metadata_reclaims_capacity_across_restarts() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-retention-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let mut store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    for index in 0..MAX_OUTBOUND_OPERATIONS * 4 {
        let context_id = format!("context-retention-{index:04}");
        let ticket = super::super::test_artifact_helpers::persisted_test_ticket(&context_id);
        let (_, permit) = store
            .start(
                &context_id,
                &ticket.context_plan.package_binding().plan_digest,
                false,
                1,
            )
            .expect("ordinary completions and cancellations cannot consume lifetime capacity");
        write_owner_metadata(&store, &context_id);
        assert!(store.update(&context_id, |status| {
            status.phase = if index % 2 == 0 {
                ManagedContextOutboundOperationPhase::Completed
            } else {
                ManagedContextOutboundOperationPhase::Failed
            };
            status.retryable = false;
        }));
        drop(permit);
        store.finish(&context_id);
        if index % 32 == 31 {
            store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
        }
    }
    let reopened = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    assert!(reopened
        .start("context-after-reopen", "sha256:next", false, 1)
        .is_ok());
    assert!(
        reopened.get("context-retention-0000").is_none(),
        "evicted durable status must disappear too"
    );
    assert!(!root
        .join(".operations/context-retention-0000-owner.json")
        .exists());
    assert!(fs::read_dir(root.join(".operations")).unwrap().count() < MAX_OUTBOUND_OPERATIONS * 3);
}

#[test]
fn r4_abandoned_retryable_operations_retire_after_recovery_state_expires() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-abandoned-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    // Retryable failures are never terminal receipts, so enough abandoned
    // copies fill the metadata quota while no package or upload remains.
    let ids = (0..MAX_OUTBOUND_OPERATIONS - 1)
        .map(|index| format!("context-abandoned-{index:04}"))
        .collect::<Vec<_>>();
    for id in &ids {
        let mut ticket = super::super::test_artifact_helpers::persisted_test_ticket(id);
        ticket.context_plan = ManagedKernelContextPlan::source_project_for_tests(
            id,
            "realm-1",
            "source-kernel",
            &"a".repeat(64),
            &format!("project-{id}"),
        );
        let (_, permit) = store
            .start(
                id,
                &ticket.context_plan.package_binding().plan_digest,
                false,
                1,
            )
            .unwrap();
        write_owner_metadata_for_ticket(&store, ticket);
        assert!(store.update(id, |status| {
            status.phase = ManagedContextOutboundOperationPhase::Failed;
            status.retryable = true;
        }));
        drop(permit);
        store.finish(id);
    }
    // Before expiration this owner's metadata quota is actually full.
    crate::config::write_private_file(&root.join(".operations/unknown.json"), b"{}").unwrap();
    assert!(store
        .start("context-before-expiration", "sha256:next", false, 1)
        .is_err());
    // Only the oldest are past the recovery window; the last stays viable.
    let (viable, expired) = ids.split_last().unwrap();
    for id in expired {
        let mut status = store.get(id).unwrap();
        status.updated_at_ms = 1;
        store.persist_status(&status).unwrap();
    }
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    for id in expired {
        assert!(reopened.get(id).is_none(), "{id} is no longer recoverable");
        assert!(!root
            .join(".operations")
            .join(format!("{id}-owner.json"))
            .exists());
    }
    assert!(
        reopened.get(viable).is_some(),
        "a viable retry is preserved"
    );
    let next = super::super::test_artifact_helpers::persisted_test_ticket("context-after-reopen");
    assert!(reopened
        .start(
            "context-after-reopen",
            &next.context_plan.package_binding().plan_digest,
            false,
            1
        )
        .unwrap()
        .1
        .is_some());
}

#[test]
fn r4_retirement_preserves_active_operations_and_unexpired_recovery() {
    // MP-08 / MP-11: neither age nor pressure retires live authority.
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-live-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    let active = "context-active-old";
    let viable = "context-viable-old";
    let mut active_permit = None;
    for id in [active, viable] {
        let ticket = super::super::test_artifact_helpers::persisted_test_ticket(id);
        let (_, permit) = store
            .start(
                id,
                &ticket.context_plan.package_binding().plan_digest,
                false,
                1,
            )
            .unwrap();
        write_owner_metadata(&store, id);
        let mut status = store.get(id).unwrap();
        status.updated_at_ms = 1;
        if id == viable {
            status.phase = ManagedContextOutboundOperationPhase::Failed;
            status.retryable = true;
            drop(permit);
            store.finish(id);
            let artifact_root = root.join(id);
            create_private_directory(&artifact_root).unwrap();
            let persisted = super::super::test_artifact_helpers::persisted_test_artifact(
                &ticket,
                crate::session::unix_epoch_ms(),
                1,
            );
            crate::config::write_private_file(
                &artifact_root.join("state.json"),
                &serde_json::to_vec(&persisted).unwrap(),
            )
            .unwrap();
            crate::config::write_private_file(&artifact_root.join("managed-context.pkg"), b"x")
                .unwrap();
        } else {
            active_permit = permit;
        }
        store.persist_status(&status).unwrap();
        store.state.lock().unwrap().insert(id.into(), status);
    }
    store.reclaim_operation_metadata(None).unwrap();
    assert!(
        store.get(active).is_some(),
        "a live old operation retains authority"
    );
    assert!(
        store.get(viable).is_some(),
        "a matching unexpired package retains retry authority"
    );
    drop(active_permit);
    store.finish(active);
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    assert!(
        reopened.get(active).is_none(),
        "abandoned old operation has no recovery package"
    );
    assert!(
        reopened.get(viable).is_some(),
        "unexpired package still resumes after reopen"
    );
}

#[test]
fn mp08_mp11_metadata_retirement_preserves_unfinished_and_retryable_bindings() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-expiry-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    for (id, phase, retryable) in [
        (
            "context-active",
            ManagedContextOutboundOperationPhase::Preparing,
            false,
        ),
        (
            "context-retry",
            ManagedContextOutboundOperationPhase::Failed,
            true,
        ),
        (
            "context-completed",
            ManagedContextOutboundOperationPhase::Completed,
            false,
        ),
        (
            "context-cancelled",
            ManagedContextOutboundOperationPhase::Failed,
            false,
        ),
    ] {
        let ticket = super::super::test_artifact_helpers::persisted_test_ticket(id);
        let (_, permit) = store
            .start(
                id,
                &ticket.context_plan.package_binding().plan_digest,
                false,
                1,
            )
            .unwrap();
        write_owner_metadata(&store, id);
        let mut status = store.get(id).unwrap();
        status.phase = phase;
        status.retryable = retryable;
        status.updated_at_ms =
            if retryable || phase == ManagedContextOutboundOperationPhase::Preparing {
                crate::session::unix_epoch_ms()
            } else {
                1
            };
        store.persist_status(&status).unwrap();
        drop(permit);
        store.finish(id);
    }
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    for id in ["context-active", "context-retry"] {
        assert!(reopened.get(id).is_some());
        assert!(root
            .join(".operations")
            .join(format!("{id}-owner.json"))
            .is_file());
    }
    for id in ["context-completed", "context-cancelled"] {
        assert!(
            reopened.get(id).is_none(),
            "expired terminal status must retire"
        );
        assert!(!root
            .join(".operations")
            .join(format!("{id}-owner.json"))
            .exists());
    }
    assert!(reopened
        .start(
            "context-retry",
            &super::super::test_artifact_helpers::persisted_test_ticket("context-retry")
                .context_plan
                .package_binding()
                .plan_digest,
            false,
            1
        )
        .unwrap()
        .1
        .is_some());
}

#[test]
fn mp08_mp11_retirement_tombstone_settles_after_crash() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-tombstone-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    let id = "context-retiring";
    let ticket = super::super::test_artifact_helpers::persisted_test_ticket(id);
    let digest = ticket.context_plan.package_binding().plan_digest;
    let (_, permit) = store.start(id, &digest, false, 1).unwrap();
    write_owner_metadata(&store, id);
    assert!(store.update(id, |status| status.phase =
        ManagedContextOutboundOperationPhase::Completed));
    drop(permit);
    store.finish(id);
    let parent = store.status_parent().unwrap();
    fs::rename(
        parent.join(format!("{id}.json")),
        parent.join(format!(".retired-{id}.json")),
    )
    .unwrap();
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root).unwrap();
    assert!(reopened.get(id).is_none());
    assert_eq!(
        fs::read_dir(parent).unwrap().count(),
        0,
        "a young retirement tombstone must settle all matching owner files on reopen"
    );
}

#[test]
fn mp08_mp11_retirement_keeps_rebound_plan_index_and_live_terminal_status() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-rebound-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    let first = "context-old";
    let second = "context-new";
    let digest = super::super::test_artifact_helpers::persisted_test_ticket(first)
        .context_plan
        .package_binding()
        .plan_digest;
    let (_, permit) = store.start(first, &digest, false, 1).unwrap();
    write_owner_metadata(&store, first);
    assert!(store.update(first, |status| status.phase =
        ManagedContextOutboundOperationPhase::Completed));
    let mut status = store.get(first).unwrap();
    status.updated_at_ms = 1;
    store.persist_status(&status).unwrap();
    store.reclaim_operation_metadata(None).unwrap();
    assert!(
        store.get(first).is_some(),
        "live terminal update still owns its recovery bindings"
    );
    drop(permit);
    store.finish(first);
    let (_, second_permit) = store.start(second, &digest, false, 1).unwrap();
    write_owner_metadata(&store, second);
    // Model a shared plan index already rebound while an old receipt remains.
    crate::config::write_private_file(
        &store.status_parent().unwrap().join(format!("{first}.json")),
        &serde_json::to_vec(&status).unwrap(),
    )
    .unwrap();
    write_owner_metadata(&store, first);
    write_owner_metadata(&store, second);
    drop(second_permit);
    store.finish(second);
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root).unwrap();
    assert!(reopened.get(first).is_none());
    assert!(reopened.get(second).is_some());
    let parent = reopened.status_parent().unwrap();
    assert!(!parent.join(format!("{first}-owner.json")).exists());
    let saved: PersistedOwnerTicket = serde_json::from_slice(
        &fs::read(parent.join(format!(
            "owner-{}.json",
            digest.trim_start_matches("sha256:")
        )))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved.ticket.context_plan.context_id(), second);
}

#[test]
fn mp08_mp11_retirement_preserves_ambiguous_tombstone_with_unfinished_status() {
    let root = std::env::temp_dir().join(format!(
        "chariox-operation-ambiguous-{:032x}",
        rand::random::<u128>()
    ));
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
    let id = "context-ambiguous";
    let digest = super::super::test_artifact_helpers::persisted_test_ticket(id)
        .context_plan
        .package_binding()
        .plan_digest;
    let (_, permit) = store.start(id, &digest, false, 1).unwrap();
    write_owner_metadata(&store, id);
    let mut old = store.get(id).unwrap();
    old.phase = ManagedContextOutboundOperationPhase::Completed;
    old.updated_at_ms = 1;
    let parent = store.status_parent().unwrap();
    crate::config::write_private_file(
        &parent.join(format!(".retired-{id}.json")),
        &serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    drop(permit);
    store.finish(id);
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root).unwrap();
    assert_eq!(
        reopened.get(id).unwrap().phase,
        ManagedContextOutboundOperationPhase::Preparing
    );
    assert!(parent.join(format!("{id}-owner.json")).exists());
    assert!(
        parent.join(format!(".retired-{id}.json")).exists(),
        "ambiguous retirement must retain unfinished authority"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn r9_distinct_busy_owner_selections_reclaim_unadmitted_preparations() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!(
        "chariox-owner-busy-distinct-{:032x}",
        rand::random::<u128>()
    ));
    create_private_directory(&root).unwrap();
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config.user_config_path = root.join("config.toml");
    config.user_config.history.operational.path =
        Some(root.join("history.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config = config.with_session_history_root(root.join("sessions"));
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        account_id: "account".into(),
        user_id: "owner".into(),
        realm_id: "realm".into(),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("synthetic-test-enrollment".into()),
        kernel_public_key_thumbprint: Some(public_key_thumbprint(&config.relay_public_key)),
        ..Default::default()
    });
    let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    let selection = OwnerManagedTransfer {
        target: ManagedContextTransferTarget {
            relay_realm_id: "realm".into(),
            machine_id: "target-machine".into(),
            kernel_id: "target-kernel".into(),
            relay_public_key: config.relay_public_key.clone(),
            key_thumbprint: public_key_thumbprint(&config.relay_public_key),
        },
        context_selection: OwnerManagedContextSelection {
            event_connections: Default::default(),
            kernel_context: OwnerManagedKernelSelection::Empty,
            development_setup: OwnerManagedDevelopmentSelection::Empty,
        },
    };
    let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
    let held = (0..2)
        .map(|index| {
            store
                .start(
                    &format!("context-held-{index}"),
                    "sha256:held",
                    false,
                    BULK_TRANSFER_SLOTS,
                )
                .unwrap()
                .1
                .unwrap()
        })
        .collect::<Vec<_>>();
    let operations = root.join("outbound/.operations");
    for index in 0..MAX_OUTBOUND_OPERATIONS * 2 {
        let mut distinct = selection.clone();
        distinct.target.machine_id = format!("busy-machine-{index}");
        distinct.target.kernel_id = format!("busy-kernel-{index}");
        let ticket = store
            .prepare_owner_ticket(&config, &runtime, distinct)
            .expect("distinct rejected selections must not fill durable capacity");
        let plan = ticket.context_plan.package_binding();
        let error = store
            .start(&plan.context_id, &plan.plan_digest, false, 1)
            .unwrap_err();
        assert!(error.to_string().contains("concurrency limit"));
        assert!(store.get(&plan.context_id).is_none());
    }
    drop(held);
    drop(store);
    let reopened = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
    assert_eq!(
        fs::read_dir(&operations).unwrap().count(),
        2,
        "only admitted held statuses survive restart"
    );
    let ticket = reopened
        .prepare_owner_ticket(&config, &runtime, selection)
        .unwrap();
    let plan = ticket.context_plan.package_binding();
    let (_, permit) = reopened
        .start(&plan.context_id, &plan.plan_digest, false, 1)
        .expect("fresh copy admitted after released slots and reopen");
    assert!(permit.is_some());
    drop(permit);
    reopened.finish(&plan.context_id);
    drop(router);
}

#[tokio::test(flavor = "current_thread")]
async fn mp08_mp11_source_owner_operation_status_and_binding_survive_restart() {
    crate::test_support::isolated_env_test!();
    let _lock = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!(
        "chariox-owner-status-{:032x}",
        rand::random::<u128>()
    ));
    create_private_directory(&root).unwrap();
    let _cleanup = ArtifactRootCleanup::new(root.clone());
    let mut config = DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config.user_config_path = root.join("config.toml");
    config.user_config.history.operational.path =
        Some(root.join("history.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config = config.with_session_history_root(root.join("sessions"));
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        account_id: "account".into(),
        user_id: "owner".into(),
        realm_id: "realm".into(),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("synthetic-test-enrollment".into()),
        kernel_public_key_thumbprint: Some(public_key_thumbprint(&config.relay_public_key)),
        ..Default::default()
    });
    let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    let selection = OwnerManagedTransfer {
        target: ManagedContextTransferTarget {
            relay_realm_id: "realm".into(),
            machine_id: "target-machine".into(),
            kernel_id: "target-kernel".into(),
            relay_public_key: config.relay_public_key.clone(),
            key_thumbprint: public_key_thumbprint(&config.relay_public_key),
        },
        context_selection: OwnerManagedContextSelection {
            event_connections: Default::default(),
            kernel_context: OwnerManagedKernelSelection::Empty,
            development_setup: OwnerManagedDevelopmentSelection::Empty,
        },
    };
    let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
    // MP-08/MP-11: enrolled local clients create runtime Projects as the
    // authenticated owner, even though provider credentials use `local`.
    let worktree = crate::test_support::TestWorktree::new("owner-source-project");
    let caller = router
        .local_command_caller(
            crate::runtime::command::KernelCommandSource::LocalCli,
            crate::local::KernelConnectionClass::Terminal,
        )
        .await;
    let response = runtime
        .create_session_response(
            worktree
                .session_request()
                .with_owner_user_id(caller.user_id.unwrap()),
        )
        .await
        .unwrap();
    let crate::local::LocalDaemonResponse::SessionCreated { session, .. } = response else {
        panic!("session response")
    };
    assert_eq!(session.owner_user_id(), "owner");
    let mut project_selection = selection.clone();
    project_selection.context_selection.development_setup =
        OwnerManagedDevelopmentSelection::SourceProjects {
            projects: vec![
                crate::managed_context::owner_managed::OwnerManagedSourceProject {
                    project_id: session.project_id().to_string(),
                    repositories: vec![OwnerManagedRepositorySelection {
                        role:
                            crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                        workspace_id: session.workspace_id().to_string(),
                        worktree_id: None,
                    }],
                },
            ],
        };
    let project_ticket = store
        .prepare_owner_ticket(&config, &runtime, project_selection)
        .expect("MP-08 enrolled runtime owner Project must be admitted");
    let project_plan = project_ticket.context_plan.package_binding();
    let (_, project_permit) = store
        .start(
            &project_plan.context_id,
            &project_plan.plan_digest,
            false,
            1,
        )
        .unwrap();
    assert!(project_permit.is_some());
    drop(project_permit);
    store.finish(&project_plan.context_id);
    for (runtime_owner, allowed) in [("local", true), ("foreign-owner", false)] {
        let workspace = crate::test_support::TestWorktree::new("owner-admission-legacy-foreign");
        let response = runtime
            .create_session_response(
                workspace
                    .session_request()
                    .with_owner_user_id(runtime_owner),
            )
            .await
            .unwrap();
        let crate::local::LocalDaemonResponse::SessionCreated { session, .. } = response else {
            panic!("session response")
        };
        let mut selection = selection.clone();
        selection.context_selection.development_setup =
            OwnerManagedDevelopmentSelection::SourceProjects {
                projects: vec![
                    crate::managed_context::owner_managed::OwnerManagedSourceProject {
                        project_id: session.project_id().to_string(),
                        repositories: vec![OwnerManagedRepositorySelection {
                    role:
                        crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                    workspace_id: session.workspace_id().to_string(),
                    worktree_id: None,
                }],
                    },
                ],
            };
        assert_eq!(
            store
                .prepare_owner_ticket(&config, &runtime, selection)
                .is_ok(),
            allowed
        );
    }
    let mut ticket = store
        .prepare_owner_ticket(&config, &runtime, selection.clone())
        .unwrap();
    // MP-08/MP-11: a failed first status write leaves no phantom operation;
    // owner preparation reuses the unconsumed binding and can start it.
    let failed_context = ticket.context_plan.context_id().to_string();
    let blocked_status = root
        .join("outbound/.operations")
        .join(format!("{failed_context}.json"));
    fs::create_dir(&blocked_status).unwrap();
    assert!(store
        .start(
            &failed_context,
            &ticket.context_plan.package_binding().plan_digest,
            false,
            1
        )
        .is_err());
    assert!(store.get(&failed_context).is_none());
    assert!(store.active_context_ids().is_empty());
    fs::remove_dir(&blocked_status).unwrap();
    ticket = store
        .prepare_owner_ticket(&config, &runtime, selection.clone())
        .unwrap();
    assert_eq!(ticket.context_plan.context_id(), failed_context);
    let plan = ticket.context_plan.package_binding();
    // MP-08/MP-11: ambiguous/noninteractive admission and a disconnected
    // source stop before creating an operation or reaching Cloud.
    for (interactive, include_ticket, include_owner) in [
        (false, false, true),
        (true, true, true),
        (true, false, false),
        (true, false, true),
    ] {
        let request = crate::local::LocalDaemonRequest::StartManagedContextTransfer(Box::new(
            crate::local::StartManagedContextTransferRequest {
                ticket: include_ticket.then(|| ticket.clone()),
                owner_managed: include_owner.then(|| selection.clone()),
                interactive,
                launch_id: None,
            },
        ));
        let error = crate::runtime::managed_context_outbound_control::execute_managed_context_outbound_request(
            config.clone(), Arc::new(RwLock::new(RelayClientState::default())), store.clone(),
            runtime.provider_account_profile_registry().clone(), runtime.clone(),
            crate::runtime::managed_context_outbound_control::OutboundRequester { user_id: "owner", session_id: None, defer_transient_stopped_report: false }, request,
        ).unwrap_err();
        if interactive && include_owner && !include_ticket {
            assert!(error
                .to_string()
                .contains("Source kernel is offline or stale"));
        }
        assert!(store.get(&plan.context_id).is_none());
    }
    let (_, permit) = store
        .start(&plan.context_id, &plan.plan_digest, false, 1)
        .unwrap();
    drop(permit);
    let reopened = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
    assert_eq!(
        reopened.get(&plan.context_id).unwrap().plan_digest,
        plan.plan_digest
    );
    assert_eq!(
        reopened
            .prepare_owner_ticket(&config, &runtime, selection.clone())
            .unwrap(),
        ticket
    );
    reopened
        .authorize_status_owner(&config, &plan.context_id)
        .unwrap();
    let mut foreign = config.clone();
    foreign.cloud_relay.as_mut().unwrap().user_id = "another-owner".into();
    assert!(reopened
        .authorize_status_owner(&foreign, &plan.context_id)
        .is_err());
    foreign.cloud_relay.as_mut().unwrap().user_id = "owner".into();
    foreign.cloud_relay.as_mut().unwrap().account_id = "another-account".into();
    assert!(reopened
        .authorize_status_owner(&foreign, &plan.context_id)
        .is_err());
    let mut unavailable = selection.clone();
    unavailable.context_selection.development_setup =
        OwnerManagedDevelopmentSelection::SourceProjects {
            projects: vec![
                crate::managed_context::owner_managed::OwnerManagedSourceProject {
                    project_id: "missing-project".into(),
                    repositories: vec![],
                },
            ],
        };
    assert!(reopened
        .prepare_owner_ticket(&config, &runtime, unavailable)
        .is_err());
    // MP-08/MP-11: a start refused before status admission (both transfer
    // slots busy) retires its preparation; reopening also retires indexed
    // unconsumed preparations left by a crash before admission.
    let held = (0..2)
        .map(|index| {
            reopened
                .start(
                    &format!("context-slot-{index}"),
                    "sha256:slot",
                    false,
                    BULK_TRANSFER_SLOTS,
                )
                .unwrap()
                .1
                .expect("occupy a transfer slot")
        })
        .collect::<Vec<_>>();
    let mut busy = selection.clone();
    busy.target.machine_id = "busy-target-machine".into();
    for _ in 0..4 {
        let ticket = reopened
            .prepare_owner_ticket(&config, &runtime, busy.clone())
            .unwrap();
        let plan = ticket.context_plan.package_binding();
        assert!(reopened
            .start(&plan.context_id, &plan.plan_digest, false, 1)
            .is_err());
        assert!(!root
            .join("outbound/.operations")
            .join(format!("{}-owner.json", plan.context_id))
            .exists());
    }
    drop(held);
    write_owner_metadata(&reopened, "context-orphan-a");
    write_owner_metadata(&reopened, "context-orphan-b");
    let operations = root.join("outbound/.operations");
    let reopened = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
    reopened.reclaim_operation_metadata(None).unwrap();
    assert!(!operations.join("context-orphan-a-owner.json").exists());
    assert!(!operations.join("context-orphan-b-owner.json").exists());
    let names = fs::read_dir(&operations)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let bindings = names.iter().filter(|name| name.ends_with("-owner.json"));
    let indexes = names.iter().filter(|name| {
        name.strip_prefix("owner-")
            .and_then(|name| name.strip_suffix(".json"))
            .is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    });
    assert_eq!(
        bindings.count(),
        indexes.count(),
        "one context binding per prepared owner plan"
    );
    let ticket = reopened
        .prepare_owner_ticket(&config, &runtime, busy)
        .unwrap();
    let plan = ticket.context_plan.package_binding();
    assert!(reopened
        .start(&plan.context_id, &plan.plan_digest, false, 1)
        .is_ok());
    drop(router);
    fs::remove_dir_all(root).unwrap();
}
