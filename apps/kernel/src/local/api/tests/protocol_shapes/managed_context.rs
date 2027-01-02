use super::*;

#[test]
fn plain_workspace_launch_and_relay_shapes_are_versioned() {
    use crate::managed_context::development::{
        DevelopmentRepositoryRole, DevelopmentWorkspaceKind,
    };
    use crate::transport::relay_peer::RelayManagedContextImportedRepository;
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    let local = crate::local::ManagedContextRepositoryLaunchTarget {
        workspace_kind: DevelopmentWorkspaceKind::Directory,
        repository_id: "office".into(),
        role: DevelopmentRepositoryRole::Primary,
        target_directory: "office".into(),
        workspace_path: "/managed/context/office".into(),
        head_sha: String::new(),
    };
    assert_eq!(
        serde_json::to_value(&local).unwrap(),
        serde_json::json!({
            "workspaceKind": "directory", "repositoryId": "office", "role": "primary",
            "targetDirectory": "office", "workspacePath": "/managed/context/office", "headSha": ""
        })
    );
    let relay = RelayManagedContextImportedRepository {
        workspace_kind: local.workspace_kind,
        repository_id: local.repository_id,
        role: local.role,
        target_directory: local.target_directory,
        destination_path: local.workspace_path,
        head_sha: local.head_sha,
    };
    assert_eq!(
        serde_json::to_value(&relay).unwrap(),
        serde_json::json!({
            "workspace_kind": "directory", "repository_id": "office", "role": "primary",
            "target_directory": "office", "destination_path": "/managed/context/office", "head_sha": ""
        })
    );
    let mut legacy = serde_json::to_value(&relay).unwrap();
    legacy.as_object_mut().unwrap().remove("workspace_kind");
    legacy["head_sha"] = serde_json::json!("a".repeat(40));
    let restored: RelayManagedContextImportedRepository =
        serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(restored.workspace_kind, DevelopmentWorkspaceKind::Git);
    assert_eq!(serde_json::to_value(restored).unwrap(), legacy);
}

#[test]
fn local_daemon_managed_context_outbound_shape_is_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let plan = crate::managed_bootstrap::ManagedKernelContextPlan::source_project_for_tests(
        "context-1",
        "realm-1",
        "source-kernel",
        &"a".repeat(64),
        "project-1",
    );
    let ticket = crate::managed_context::outbound_service::ManagedContextTransferTicket {
        environment_id: "environment-1".to_string(),
        context_plan: plan,
        target: crate::managed_context::outbound_service::ManagedContextTransferTarget {
            relay_realm_id: "realm-1".to_string(),
            machine_id: "target-machine".to_string(),
            kernel_id: "target-kernel".to_string(),
            relay_public_key: "target-public-key".to_string(),
            key_thumbprint: "b".repeat(64),
        },
    };
    let status = crate::managed_context::outbound_service::ManagedContextOutboundOperationStatus {
        context_id: "context-1".to_string(),
        plan_digest: ticket.context_plan.package_binding().plan_digest,
        phase: crate::managed_context::outbound_service::ManagedContextOutboundOperationPhase::Uploading,
        accepted_bytes: 512,
        package_size_bytes: 1_024,
        receipt: None,
        failure_code: None,
        failure_message: None,
        retryable: false,
        updated_at_ms: 1_234,
    };
    let snapshot = serde_json::json!([
        LocalDaemonRequest::StartManagedContextTransfer(Box::new(
            crate::local::StartManagedContextTransferRequest {
                ticket: Some(ticket),
                owner_managed: None,
                interactive: false,
                launch_id: None,
            }
        ),),
        LocalDaemonRequest::GetManagedContextTransferStatus(
            crate::local::GetManagedContextTransferStatusRequest {
                context_id: "context-1".to_string(),
            },
        ),
        LocalDaemonRequest::GetManagedContextLaunchTarget(
            crate::local::GetManagedContextLaunchTargetRequest {
                context_id: "context-1".to_string(),
                plan_digest: status.plan_digest.clone(),
            },
        ),
        LocalDaemonResponse::ManagedContextTransferStarted {
            copy_summary: None,
            status: status.clone(),
        },
        LocalDaemonResponse::ManagedContextTransferStatus {
            copy_summary: None,
            status: status.clone(),
        },
        LocalDaemonResponse::ManagedContextLaunchTarget {
            target: crate::local::ManagedContextLaunchTarget {
                destination: None,
                environment_id: "environment-empty".to_string(),
                kernel_id: "target-kernel".to_string(),
                context_id: "context-empty".to_string(),
                plan_digest: status.plan_digest.clone(),
                development: crate::local::ManagedContextDevelopmentLaunchTarget::Empty {
                    workspace_path: "/managed/empty-workspace".to_string(),
                },
            },
        },
        LocalDaemonResponse::ManagedContextLaunchTarget {
            target: crate::local::ManagedContextLaunchTarget {
                destination: None,
                environment_id: "environment-1".to_string(),
                kernel_id: "target-kernel".to_string(),
                context_id: "context-1".to_string(),
                plan_digest: status.plan_digest,
                development: crate::local::ManagedContextDevelopmentLaunchTarget::FromSource {
                    projects: vec![crate::local::ManagedContextProjectLaunchTarget {
                        copy_origin: None,
                        project_id: "project-1".to_string(),
                        destination_root: "/managed/context".to_string(),
                        primary_repository_id: "repository-1".to_string(),
                        repositories: vec![crate::local::ManagedContextRepositoryLaunchTarget {
                        workspace_kind:
                            crate::managed_context::development::DevelopmentWorkspaceKind::Git,
                        repository_id: "repository-1".to_string(),
                        role:
                            crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                        target_directory: "primary".to_string(),
                        workspace_path: "/managed/context/primary".to_string(),
                        head_sha: "c".repeat(40),
                    }],
                    }]
                },
            },
        },
    ]);
    assert_eq!(
        snapshot.pointer("/0/StartManagedContextTransfer/ticket/environmentId"),
        Some(&serde_json::json!("environment-1"))
    );
    assert_eq!(
        snapshot.pointer("/0/StartManagedContextTransfer/ticket/contextPlan/developmentSetup/kind"),
        Some(&serde_json::json!("source_projects"))
    );
    assert_eq!(
        snapshot.pointer("/3/ManagedContextTransferStarted/status/phase"),
        Some(&serde_json::json!("uploading"))
    );
    assert_eq!(
        snapshot.pointer("/5/ManagedContextLaunchTarget/target/development/workspacePath"),
        Some(&serde_json::json!("/managed/empty-workspace"))
    );
    assert_eq!(
        snapshot.pointer(
            "/6/ManagedContextLaunchTarget/target/development/projects/0/repositories/0/workspacePath"
        ),
        Some(&serde_json::json!("/managed/context/primary"))
    );
    assert_eq!(
        snapshot.pointer("/6/ManagedContextLaunchTarget/target/development/projects/0/projectId"),
        Some(&serde_json::json!("project-1"))
    );
    assert_eq!(
        snapshot
            .pointer("/6/ManagedContextLaunchTarget/target/development/projects/0/destinationRoot"),
        Some(&serde_json::json!("/managed/context"))
    );
    let serialized = serde_json::to_string(&snapshot).expect("managed-context shape should encode");
    assert_eq!(
        format!("{:x}", Sha256::digest(serialized.as_bytes())),
        "49b64e6deea2c8616066fc36b22c98f50f4b908fd900401268e322f60cc02ffb"
    );
}

#[test]
fn local_daemon_managed_context_completed_receipt_uses_public_camel_case_shape() {
    use crate::transport::relay_peer::{
        RelayManagedContextImportReceipt, RelayManagedContextImportedRepository,
        RelayManagedDevelopmentContextImportReceipt, RelayManagedKernelContextImportReceipt,
    };

    let relay_receipt =
        RelayManagedContextImportReceipt {
            destination: None,
            transfer_id: "transfer-1".to_string(),
            archive_sha256: "a".repeat(64),
            plan_digest: "sha256:plan".to_string(),
            development: RelayManagedDevelopmentContextImportReceipt::FromSource {
                projects: vec![
                    crate::transport::relay_peer::RelayManagedContextImportedProject {
                        project_id: "project-1".to_string(),
                        destination_root: "/managed/context".to_string(),
                        primary_repository_id: "repository-1".to_string(),
                        repositories: vec![RelayManagedContextImportedRepository {
                workspace_kind: crate::managed_context::development::DevelopmentWorkspaceKind::Git,
                repository_id: "repository-1".to_string(),
                role: crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                target_directory: "primary".to_string(),
                destination_path: "/managed/context/primary".to_string(),
                head_sha: "b".repeat(40),
            }],
                    },
                ],
            },
            kernel_context: RelayManagedKernelContextImportReceipt::FromKernel {
                context_id: "context-1".to_string(),
                source_kernel_id: "home-kernel".to_string(),
                source_key_thumbprint: "c".repeat(64),
                snapshot_sha256: "d".repeat(64),
                extension_count: 1,
                dependency_count: 2,
            },
            receipt_sha256: "e".repeat(64),
        };
    let relay_serialized = serde_json::to_value(&relay_receipt)
        .expect("relay receipt should retain its snake_case wire shape");
    assert_eq!(
        relay_serialized.pointer("/transfer_id"),
        Some(&serde_json::json!("transfer-1"))
    );
    assert_eq!(
        relay_serialized.pointer("/development/projects/0/project_id"),
        Some(&serde_json::json!("project-1"))
    );
    assert_eq!(
        relay_serialized.pointer("/development/projects/0/repositories/0/destination_path"),
        Some(&serde_json::json!("/managed/context/primary"))
    );
    assert_eq!(
        relay_serialized.pointer("/kernel_context/source_kernel_id"),
        Some(&serde_json::json!("home-kernel"))
    );
    assert!(relay_serialized.get("transferId").is_none());
    assert!(relay_serialized
        .pointer("/development/projects/0/projectId")
        .is_none());
    assert!(relay_serialized
        .pointer("/development/projects/0/repositories/0/workspacePath")
        .is_none());
    assert!(relay_serialized
        .pointer("/kernelContext/sourceKernelId")
        .is_none());

    let response = LocalDaemonResponse::ManagedContextTransferStatus {
            copy_summary: None,
        status: crate::managed_context::outbound_service::ManagedContextOutboundOperationStatus {
            context_id: "context-1".to_string(),
            plan_digest: "sha256:plan".to_string(),
            phase: crate::managed_context::outbound_service::ManagedContextOutboundOperationPhase::Completed,
            accepted_bytes: 1_024,
            package_size_bytes: 1_024,
            receipt: Some(relay_receipt.into()),
            failure_code: None,
            failure_message: None,
            retryable: false,
            updated_at_ms: 42,
        },
    };

    let serialized =
        serde_json::to_value(response).expect("public managed-context response should serialize");
    let receipt = serialized
        .pointer("/ManagedContextTransferStatus/status/receipt")
        .expect("completed response should include its receipt");
    assert_eq!(
        receipt.pointer("/transferId"),
        Some(&serde_json::json!("transfer-1"))
    );
    assert_eq!(
        receipt.pointer("/archiveSha256"),
        Some(&serde_json::json!("a".repeat(64)))
    );
    assert_eq!(
        receipt.pointer("/development/projects/0/projectId"),
        Some(&serde_json::json!("project-1"))
    );
    assert_eq!(
        receipt.pointer("/development/projects/0/repositories/0/targetDirectory"),
        Some(&serde_json::json!("primary"))
    );
    assert_eq!(
        receipt.pointer("/kernelContext/sourceKernelId"),
        Some(&serde_json::json!("home-kernel"))
    );
    assert_eq!(
        receipt.pointer("/receiptSha256"),
        Some(&serde_json::json!("e".repeat(64)))
    );
    assert!(receipt.get("transfer_id").is_none());
    assert!(receipt
        .pointer("/development/projects/0/project_id")
        .is_none());
    assert!(receipt
        .pointer("/kernel_context/source_kernel_id")
        .is_none());
    let serialized = serde_json::to_string(&serialized)
        .expect("public managed-context receipt snapshot should encode");
    assert_eq!(
        format!("{:x}", Sha256::digest(serialized.as_bytes())),
        "a755f676a04009dea06151301ce7a3a7e5f6d40119c11b22d5a0019f97c5b359"
    );
}

#[test]
fn managed_context_launch_target_reads_schema_v4_variant_fields() {
    let development =
        serde_json::from_value::<crate::local::ManagedContextDevelopmentLaunchTarget>(
            serde_json::json!({
                "kind": "from_source",
                "projects": [{
                    "project_id": "project-1",
                    "destination_root": "/managed/context",
                    "primary_repository_id": "repository-1",
                    "repositories": [{
                        "repositoryId": "repository-1",
                        "role": "primary",
                        "targetDirectory": "primary",
                        "workspacePath": "/managed/context/primary",
                        "headSha": "c".repeat(40),
                    }],
                }],
            }),
        )
        .expect("schema-v4 launch target fields remain readable");
    assert!(matches!(
        development,
        crate::local::ManagedContextDevelopmentLaunchTarget::FromSource { .. }
    ));
    let empty = serde_json::from_value::<crate::local::ManagedContextDevelopmentLaunchTarget>(
        serde_json::json!({ "kind": "empty" }),
    )
    .expect("schema-v4 empty launch target remains readable");
    assert_eq!(
        empty,
        crate::local::ManagedContextDevelopmentLaunchTarget::Empty {
            workspace_path: String::new(),
        }
    );
}

// MP-08/MP-11: owner admission and environment-free launch require protocol 520.
#[test]
fn mp08_mp11_owner_managed_context_shapes_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let value: serde_json::Value = serde_json::from_str(r#"{"StartManagedContextTransfer":{"interactive":true,"ownerManaged":{"target":{"relayRealmId":"realm","machineId":"machine","kernelId":"kernel","relayPublicKey":"public","keyThumbprint":"thumbprint"},"contextSelection":{"kernelContext":"source_kernel_without_credentials","developmentSetup":{"kind":"source_projects","projects":[{"projectId":"project","repositories":[{"role":"primary","workspaceId":"workspace","worktreeId":null}]}]}}}}}"#).unwrap();
    let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), value);
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap())),
        "aba6c1f6db98ceeea343f8d4dc56fc7d1b1d06131fa230f73502dcf9cf6f1db6"
    );
    let value: serde_json::Value = serde_json::from_str(r#"{"ManagedContextLaunchTarget":{"target":{"destination":{"kind":"owner_managed_machine","machineId":"machine","kernelId":"kernel"},"kernelId":"kernel","contextId":"context","planDigest":"digest","development":{"kind":"empty","workspacePath":"/home/user/chariox-contexts/context/workspace"}}}}"#).unwrap();
    let response: LocalDaemonResponse = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(response).unwrap(), value);
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap())),
        "07030d79fe7fc60ef4e5145cb8d73e53146d34b82362bd725caad55ed327b489"
    );
}

#[test]
fn local_daemon_owner_managed_event_connection_selection_shape_is_versioned() {
    use crate::managed_context::package::{
        ManagedContextEventConnectionSelection, ManagedContextPlanBinding,
    };
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("owner-managed-event-connections-1000.json")).unwrap();
    assert_eq!(
        fixture["local_protocol"],
        serde_json::json!(LOCAL_DAEMON_PROTOCOL_VERSION)
    );
    assert_eq!(
        fixture["peer_protocol"],
        serde_json::json!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION)
    );

    let request: LocalDaemonRequest = serde_json::from_value(fixture["request"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), fixture["request"]);
    let LocalDaemonRequest::StartManagedContextTransfer(start) = &request else {
        panic!("fixture request must start a managed-context transfer")
    };
    let selected = ManagedContextEventConnectionSelection::Selected {
        connection_ids: vec!["connection-a".to_string(), "connection-b".to_string()],
    };
    assert_eq!(
        start
            .owner_managed
            .as_ref()
            .unwrap()
            .context_selection
            .event_connections,
        selected
    );

    // The peer arm request carries the plan binding, selection included.
    let plan: ManagedContextPlanBinding = serde_json::from_value(fixture["plan"].clone()).unwrap();
    assert_eq!(plan.event_connections, selected);
    assert_eq!(serde_json::to_value(&plan).unwrap(), fixture["plan"]);

    // Requests and plans that do not use the item keep their earlier shape.
    let mut without = fixture["request"].clone();
    without["StartManagedContextTransfer"]["ownerManaged"]["contextSelection"]
        .as_object_mut()
        .unwrap()
        .remove("eventConnections");
    let request: LocalDaemonRequest = serde_json::from_value(without.clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), without);
    let mut plan_without = fixture["plan"].clone();
    plan_without
        .as_object_mut()
        .unwrap()
        .remove("eventConnections");
    let plan: ManagedContextPlanBinding = serde_json::from_value(plan_without.clone()).unwrap();
    assert!(plan.event_connections.is_none());
    assert_eq!(serde_json::to_value(&plan).unwrap(), plan_without);

    // The wire spelling is camelCase; the snake_case field is not accepted.
    let mut misspelled = fixture["plan"].clone();
    misspelled["eventConnections"] = serde_json::json!({
        "kind": "selected", "connection_ids": ["connection-a"]
    });
    assert!(serde_json::from_value::<ManagedContextPlanBinding>(misspelled).is_err());
}

#[test]
fn copied_project_launch_target_keeps_its_origin() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let wire = include_bytes!("project-copy-origin.json");
    let fixture: serde_json::Value = serde_json::from_slice(wire).unwrap();
    let response: LocalDaemonResponse = serde_json::from_value(fixture.clone()).unwrap();
    assert_eq!(serde_json::to_value(response).unwrap(), fixture);
    assert_eq!(
        format!("{:x}", Sha256::digest(wire)),
        "e757dac783c157467e97f46d8a8d76cc1687c9307a4b006d180c873cb94adae1"
    );
}
