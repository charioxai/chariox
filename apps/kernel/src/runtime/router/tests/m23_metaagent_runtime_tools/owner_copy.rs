// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::managed_context::outbound_service::{
    start_managed_context_outbound_operation, ManagedContextOutboundCaller,
    ManagedContextOutboundOperationPhase, ManagedContextOutboundOperationStore,
    ManagedContextTransferTarget,
};
use crate::managed_context::owner_managed::{
    OwnerManagedContextSelection, OwnerManagedDevelopmentSelection, OwnerManagedKernelSelection,
    OwnerManagedTransfer,
};
use crate::managed_context::ManagedContextRuntimePort;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn owner_copy_needs_no_room_or_card() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("owner-copy", copy_without_room);
}

async fn copy_without_room() {
    let env = TestMetaRuntimeEnv::new("owner-copy");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = DaemonConfig::for_tests().with_session_history_root(env.root.join("sessions"));
    config.user_config.state.path = Some(env.root.join("state.db").display().to_string());
    config.user_config_path = env.root.join("config.toml");
    let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let projection = app.config_projection_store();
    let mut config = projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url: format!("http://{}", listener.local_addr().unwrap()),
        account_id: "account".into(),
        user_id: "owner".into(),
        realm_id: "realm".into(),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("example".into()),
        kernel_public_key_thumbprint: Some(public_key_thumbprint(&config.relay_public_key)),
        ..Default::default()
    });
    projection.update(config.clone());
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = router.runtime_state();
    runtime.owned.notification_inventory_projection.update(
        Default::default(),
        vec![chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "destination-kernel".into(),
            machine_id: "destination-machine".into(),
            machine_alias: Some("Studio".into()),
            relay_alias: None,
            kernel_alias: None,
            available_providers: vec![],
            provider_accounts: vec![],
            capabilities: vec![],
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "example".into(),
            local_protocol: None,
            kernel_started_at_ms: None,
        }],
    );
    assert_eq!(
        runtime.copy_destination_name("destination-machine"),
        "Studio"
    );
    let store = ManagedContextOutboundOperationStore::open(env.root.join("outbound")).unwrap();
    let selection = OwnerManagedTransfer {
        target: ManagedContextTransferTarget {
            relay_realm_id: "realm".into(),
            machine_id: "destination-machine".into(),
            kernel_id: "destination-kernel".into(),
            relay_public_key: config.relay_public_key.clone(),
            key_thumbprint: public_key_thumbprint(&config.relay_public_key),
        },
        context_selection: OwnerManagedContextSelection {
            event_connections: Default::default(),
            kernel_context: OwnerManagedKernelSelection::SourceKernelWithoutCredentials,
            development_setup: OwnerManagedDevelopmentSelection::Empty,
        },
    };
    let ticket = store
        .prepare_owner_ticket(&config, &runtime, selection)
        .unwrap();
    let response = serde_json::json!({
        "kind":"owner_managed_machine","sourceTargetId":"source",
        "source":{
            "relayRealmId":"realm","machineId":config.host_machine_id,"kernelId":config.daemon_id,
            "relayPublicKey":config.relay_public_key,"keyThumbprint":public_key_thumbprint(&config.relay_public_key)
        },
        "target":ticket.target,
        "contextSelection":{"kernelContext":"source_kernel_without_credentials","developmentSetup":{"kind":"empty"}}
    }).to_string();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 8192];
        let count = stream.read(&mut bytes).await.unwrap();
        assert!(bytes[..count].starts_with(b"POST /v1/kernels/context/ticket "));
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len());
        stream.write_all(reply.as_bytes()).await.unwrap();
    });
    // The target relay is deliberately offline. Reaching upload proves that
    // the owner was able to prepare the package without any Room or agent.
    let initial = start_managed_context_outbound_operation(
        config,
        Arc::new(crate::transport::relay_ports::NoopRelayPeerPort),
        store.clone(),
        runtime.provider_account_profile_registry().clone(),
        ticket,
        Some(ManagedContextOutboundCaller {
            runtime: Arc::new(runtime.clone()),
            user_id: "owner".into(),
            session_id: None,
            launch_id: None,
            defer_transient_stopped_report: false,
        }),
        true,
    )
    .unwrap();
    let stopped = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        server.await.unwrap();
        loop {
            let status = store.get(&initial.context_id).unwrap();
            if status.phase == ManagedContextOutboundOperationPhase::Failed {
                break status;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Copy is the consent");
    assert!(runtime.list_owner_interactions("owner").is_empty());
    assert!(stopped.package_size_bytes > 0, "{stopped:?}");
    assert!(stopped.receipt.is_none());
}
