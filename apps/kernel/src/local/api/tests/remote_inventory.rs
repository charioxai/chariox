use super::*;

#[test]
fn local_request_api_lists_live_remote_machines_and_kernels() {
    let config = DaemonConfig::for_tests();
    let host_machine_id = config.host_machine_id.clone();
    let harness = LocalRouterTestHarness::with_config(config);
    harness.with_app_mut(|app| {
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory {
                machines: crate::local::provider_requests::remote_machine_records(
                    vec![RelayMachinePresence {
                        machine_id: "machine-1".to_string(),
                        machine_alias: Some("workstation".to_string()),
                        os_machine_name: None,
                        machine_name_chosen: false,
                        kernel_count: 1,
                        available_providers: vec!["codex".to_string(), "opencode".to_string()],
                        provider_accounts: vec![
                            chariox_relay::protocol::RelayProviderAccountSummary {
                                copyable: false,
                                provider: "codex".to_string(),
                                state: "configured".to_string(),
                                auth_type: Some("chatgpt".to_string()),
                                account_id: Some("acct-remote-1".to_string()),
                                email: None,
                                organization_id: None,
                                organization_name: None,
                                subscription_type: None,
                                alias: Some("remote-codex".to_string()),
                            },
                        ],
                        update_needed_kernels: Vec::new(),
                    }],
                    &host_machine_id,
                ),
                ..Default::default()
            },
            vec![RelayKernelPresence {
                kernel_id: "daemon-1".to_string(),
                machine_id: "machine-1".to_string(),
                machine_alias: Some("workstation".to_string()),
                relay_alias: Some("mbp".to_string()),
                kernel_alias: Some("default".to_string()),
                available_providers: vec!["codex".to_string(), "opencode".to_string()],
                provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                    copyable: false,
                    provider: "codex".to_string(),
                    state: "configured".to_string(),
                    auth_type: Some("chatgpt".to_string()),
                    account_id: Some("acct-remote-1".to_string()),
                    email: None,
                    organization_id: None,
                    organization_name: None,
                    subscription_type: None,
                    alias: Some("remote-codex".to_string()),
                }],
                capabilities: vec!["kernel_ws".to_string()],
                accepting_remote_leases: true,
                leased_agent_count: 2,
                local_session_count: 3,
                public_key: "public-key".to_string(),
                local_protocol: None,
                kernel_started_at_ms: None,
            }],
        );
    });

    let machines = match harness
        .dispatch(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .expect("remote machines request should succeed")
    {
        LocalDaemonResponse::RemoteMachinesListed { machines, .. } => machines,
        other => panic!("unexpected response: {other:?}"),
    };
    let machine = machines
        .iter()
        .find(|machine| machine.machine_id == "machine-1")
        .expect("registered machine should be listed");
    assert_eq!(machine.machine_alias.as_deref(), Some("workstation"));
    assert_eq!(machine.display_name, "workstation");
    assert_eq!(machine.available_providers, vec!["codex", "opencode"]);
    assert_eq!(
        machine.provider_accounts[0].alias.as_deref(),
        Some("remote-codex")
    );

    let kernels = match harness
        .dispatch(LocalDaemonRequest::ListRemoteMachineKernels(
            ListRemoteMachineKernelsRequest {
                machine_ref: "workstation".to_string(),
            },
        ))
        .expect("remote machine kernels request should succeed")
    {
        LocalDaemonResponse::RemoteMachineKernelsListed { kernels, .. } => kernels,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(kernels.len(), 1);
    assert_eq!(kernels[0].kernel_id, "daemon-1");
    assert_eq!(kernels[0].available_providers, vec!["codex", "opencode"]);
    assert_eq!(
        kernels[0].provider_accounts[0].account_id.as_deref(),
        Some("acct-remote-1")
    );
    assert!(kernels[0].accepting_remote_leases);
}

#[test]
fn local_request_api_resolves_self_hosted_kernel_client_connection_from_inventory() {
    let mut config = DaemonConfig::for_tests();
    let host_machine_id = config.host_machine_id.clone();
    config.relay_url = Some("ws://relay.local".to_string());
    config.relay_token = Some("shared-token".to_string());
    let harness = LocalRouterTestHarness::with_config(config);
    harness.with_app_mut(|app| {
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory {
                machines: crate::local::provider_requests::remote_machine_records(
                    vec![RelayMachinePresence {
                        machine_id: "machine-1".to_string(),
                        machine_alias: Some("workstation".to_string()),
                        os_machine_name: None,
                        machine_name_chosen: false,
                        kernel_count: 1,
                        available_providers: vec!["opencode".to_string()],
                        provider_accounts: vec![],
                        update_needed_kernels: Vec::new(),
                    }],
                    &host_machine_id,
                ),
                ..Default::default()
            },
            vec![RelayKernelPresence {
                kernel_id: "daemon-1".to_string(),
                machine_id: "machine-1".to_string(),
                machine_alias: Some("workstation".to_string()),
                relay_alias: Some("builder-kernel".to_string()),
                kernel_alias: Some("default".to_string()),
                available_providers: vec!["opencode".to_string()],
                provider_accounts: vec![],
                capabilities: vec!["kernel_ws".to_string()],
                accepting_remote_leases: true,
                leased_agent_count: 0,
                local_session_count: 0,
                public_key: "public-key".to_string(),
                local_protocol: None,
                kernel_started_at_ms: None,
            }],
        );
    });

    let connection = match harness
        .dispatch(LocalDaemonRequest::ResolveKernelClientConnection(
            ResolveKernelClientConnectionRequest {
                kernel_ref: "daemon-1".to_string(),
                machine_ref: Some("machine-1".to_string()),
                client_id: Some("cli-1".to_string()),
                session_id: None,
                public_key_thumbprint: None,
            },
        ))
        .expect("kernel client connection resolve should succeed")
    {
        LocalDaemonResponse::KernelClientConnectionResolved { connection } => connection,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(connection.relay_url, "ws://relay.local");
    assert_eq!(connection.relay_token, "shared-token");
    assert_eq!(connection.target_daemon_id.as_deref(), Some("daemon-1"));
    assert_eq!(
        connection.target_daemon_alias.as_deref(),
        Some("builder-kernel")
    );
    assert_eq!(connection.machine_id.as_deref(), Some("machine-1"));
    assert_eq!(connection.kernel_id.as_deref(), Some("daemon-1"));
    assert_eq!(connection.token_expires_at, None);
}

#[test]
fn local_request_api_lists_same_machine_sibling_kernels_as_trusted() {
    let config = DaemonConfig::for_tests();
    let host_machine_id = config.host_machine_id.clone();
    let harness = LocalRouterTestHarness::with_config(config);
    harness.with_app_mut(|app| {
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory {
                machines: crate::local::provider_requests::remote_machine_records(
                    vec![RelayMachinePresence {
                        machine_id: host_machine_id.clone(),
                        machine_alias: Some("laptop".to_string()),
                        os_machine_name: None,
                        machine_name_chosen: false,
                        kernel_count: 2,
                        available_providers: Vec::new(),
                        provider_accounts: Vec::new(),
                        update_needed_kernels: Vec::new(),
                    }],
                    &host_machine_id,
                ),
                ..Default::default()
            },
            vec![RelayKernelPresence {
                kernel_id: "sibling-kernel".to_string(),
                machine_id: host_machine_id.clone(),
                machine_alias: Some("laptop".to_string()),
                relay_alias: None,
                kernel_alias: Some("experiments".to_string()),
                available_providers: Vec::new(),
                provider_accounts: Vec::new(),
                capabilities: vec!["kernel_ws".to_string()],
                accepting_remote_leases: true,
                leased_agent_count: 0,
                local_session_count: 1,
                public_key: "sibling-public-key".to_string(),
                local_protocol: None,
                kernel_started_at_ms: None,
            }],
        );
    });

    let machines = match harness
        .dispatch(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .expect("same-machine inventory should succeed")
    {
        LocalDaemonResponse::RemoteMachinesListed { machines, .. } => machines,
        other => panic!("unexpected response: {other:?}"),
    };
    let machine = machines
        .iter()
        .find(|machine| machine.machine_id == host_machine_id)
        .expect("local machine with sibling kernels should be listed");
    assert_eq!(machine.trust_status, RemoteMachineTrustStatus::Approved);
    assert!(!machine.pending);
    assert_eq!(machine.kernel_count, 2);
}

#[test]
fn local_request_api_lists_offline_machines_apart_from_the_machines_to_pick() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::with_config(DaemonConfig::for_tests());
    harness.with_app_mut(|app| {
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory {
                directory: None,
                machines: Vec::new(),
                offline_machines: vec![crate::local::OfflineMachineRecord {
                    directory: None,
                    machine_id: "machine-gone".to_string(),
                    display_name: "gone box".to_string(),
                    last_seen_ms: 42,
                }],
            },
            Vec::new(),
        );
    });

    match harness
        .dispatch(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .expect("remote machines request should succeed")
    {
        LocalDaemonResponse::RemoteMachinesListed {
            renewing: false,
            directory: _,
            machines,
            offline_machines,
        } => {
            assert!(
                machines.is_empty(),
                "an offline machine is never in the list to pick from"
            );
            assert_eq!(offline_machines.len(), 1);
            assert_eq!(offline_machines[0].machine_id, "machine-gone");
            assert_eq!(offline_machines[0].last_seen_ms, 42);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn local_request_api_removing_a_machine_deletes_its_registry_entry_and_it_returns_as_pending() {
    crate::test_support::isolated_env_test!();
    let config = DaemonConfig::for_tests();
    let host_machine_id = config.host_machine_id.clone();
    let harness = LocalRouterTestHarness::with_config(config);
    DaemonConfig::approve_remote_machine("machine-1").expect("approve");
    let presence = || RelayMachinePresence {
        machine_id: "machine-1".to_string(),
        machine_alias: Some("workstation".to_string()),
        os_machine_name: None,
        machine_name_chosen: false,
        kernel_count: 1,
        available_providers: Vec::new(),
        provider_accounts: Vec::new(),
        update_needed_kernels: Vec::new(),
    };
    harness.with_app_mut(|app| {
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory {
                machines: crate::local::provider_requests::remote_machine_records(
                    vec![presence()],
                    &host_machine_id,
                ),
                ..Default::default()
            },
            Vec::new(),
        );
    });
    assert!(DaemonConfig::machine_registry_entries()
        .iter()
        .any(|entry| entry.machine_id == "machine-1" && entry.approved));

    match harness
        .dispatch(LocalDaemonRequest::ForgetRemoteMachine(
            crate::local::ForgetRemoteMachineRequest {
                machine_ref: "machine-1".to_string(),
            },
        ))
        .expect("removing a machine should succeed")
    {
        LocalDaemonResponse::RemoteMachineForgotten { machine_id, .. } => {
            assert_eq!(machine_id, "machine-1")
        }
        other => panic!("unexpected response: {other:?}"),
    }

    assert!(
        DaemonConfig::machine_registry_entries()
            .iter()
            .all(|entry| entry.machine_id != "machine-1"),
        "the registry entry is deleted, not marked"
    );
    let listed =
        crate::local::provider_requests::remote_machine_records(vec![presence()], &host_machine_id);
    assert_eq!(
        listed[0].trust_status,
        crate::local::RemoteMachineTrustStatus::Pending,
        "a removed machine that connects again is a new, pending machine"
    );
}

#[test]
fn forgotten_offline_machine_survives_restart_within_24h_and_is_restored_by_approve_forgotten_only()
{
    crate::test_support::isolated_env_test!();
    let now_ms = crate::session::unix_epoch_ms();
    let two_hours_ago = now_ms.saturating_sub(2 * 60 * 60 * 1000);
    let directory = "https://cloud.test/account/realm".to_string();
    DaemonConfig::update_machine_registry(|registry| {
        registry.push(crate::config::PersistedMachineRegistration {
            machine_id: "machine-offline-undo".to_string(),
            approved: true,
            last_seen_ms: two_hours_ago,
            display_name: Some("old-mac".to_string()),
            directory: Some(directory.clone()),
            public_key_thumbprint: Some("thumb-offline-1".to_string()),
            paired_at_ms: Some(two_hours_ago),
        });
    })
    .expect("persist offline machine");

    // First kernel instance forgets the offline machine.
    {
        let harness = LocalRouterTestHarness::with_config(DaemonConfig::for_tests());
        harness.with_app_mut(|app| {
            app.remote_relay_inventory_projection_store()
                .restore_offline_machine(crate::local::OfflineMachineRecord {
                    machine_id: "machine-offline-undo".to_string(),
                    display_name: "old-mac".to_string(),
                    last_seen_ms: two_hours_ago,
                    directory: Some(directory.clone()),
                });
        });
        match harness
            .dispatch(LocalDaemonRequest::ForgetRemoteMachine(
                crate::local::ForgetRemoteMachineRequest {
                    machine_ref: "machine-offline-undo".to_string(),
                },
            ))
            .expect("forget offline machine should succeed")
        {
            LocalDaemonResponse::RemoteMachineForgotten { machine_id, .. } => {
                assert_eq!(machine_id, "machine-offline-undo");
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(DaemonConfig::worker_machine_revoked("machine-offline-undo"));
        assert!(DaemonConfig::machine_registry_entries()
            .iter()
            .all(|entry| entry.machine_id != "machine-offline-undo"));
    }

    // Second kernel instance simulates a restart reading the forgotten entry solely from disk.
    let restarted = LocalRouterTestHarness::with_config(DaemonConfig::for_tests());
    // Seed two stale pre-undo directory reads without the machine to ensure restore clears them.
    restarted.with_app_mut(|app| {
        let store = app.remote_relay_inventory_projection_store();
        store.record_directory_machines(&directory, Some(std::collections::BTreeSet::new()));
        store.record_directory_machines(&directory, Some(std::collections::BTreeSet::new()));
    });
    match restarted
        .dispatch(LocalDaemonRequest::ApproveRemoteMachine(
            crate::local::ApproveRemoteMachineRequest {
                machine_ref: "machine-offline-undo".to_string(),
                forgotten_only: true,
            },
        ))
        .expect("undo after kernel restart within 24h must succeed")
    {
        LocalDaemonResponse::RemoteMachineApproved { machine } => {
            assert_eq!(machine.machine_id, "machine-offline-undo");
            assert_eq!(machine.display_name, "old-mac");
            assert_eq!(machine.directory.as_deref(), Some(directory.as_str()));
        }
        other => panic!("unexpected response: {other:?}"),
    }

    assert!(!DaemonConfig::worker_machine_revoked(
        "machine-offline-undo"
    ));
    let restored = DaemonConfig::machine_registry_entries()
        .into_iter()
        .find(|entry| entry.machine_id == "machine-offline-undo")
        .expect("restored machine must be persisted in DaemonConfig.machines");
    assert!(restored.approved);
    assert_eq!(restored.last_seen_ms, two_hours_ago);
    assert_eq!(restored.display_name.as_deref(), Some("old-mac"));
    assert_eq!(restored.directory.as_deref(), Some(directory.as_str()));
    assert_eq!(
        restored.public_key_thumbprint.as_deref(),
        Some("thumb-offline-1")
    );

    // ListRemoteMachines must include the restored offline machine immediately, and stale
    // pre-undo directory reads must not mark it gone.
    restarted.with_app_mut(|app| {
        let store = app.remote_relay_inventory_projection_store();
        let ids = [String::from("machine-offline-undo")];
        assert!(
            store.gone_machines(&directory, ids.iter()).is_empty(),
            "stale pre-undo directory reads must be cleared on restore"
        );
    });
    match restarted
        .dispatch(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .expect("list remote machines should succeed")
    {
        LocalDaemonResponse::RemoteMachinesListed {
            offline_machines, ..
        } => {
            let entry = offline_machines
                .iter()
                .find(|machine| machine.machine_id == "machine-offline-undo")
                .expect("restored machine must appear in offline_machines");
            assert_eq!(entry.display_name, "old-mac");
            assert_eq!(entry.last_seen_ms, two_hours_ago);
            assert_eq!(entry.directory.as_deref(), Some(directory.as_str()));
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // A second forgotten_only approve for the same machine must be refused cleanly.
    let err = restarted
        .dispatch(LocalDaemonRequest::ApproveRemoteMachine(
            crate::local::ApproveRemoteMachineRequest {
                machine_ref: "machine-offline-undo".to_string(),
                forgotten_only: true,
            },
        ))
        .expect_err("already-restored machine must not restore twice");
    assert!(
        err.to_string().contains("was forgotten on this kernel"),
        "unexpected error: {err}"
    );

    // A persisted forgotten entry older than 24 hours must be pruned and refused.
    let expired_at = now_ms.saturating_sub(crate::config::FORGOTTEN_MACHINE_UNDO_WINDOW_MS + 1_000);
    DaemonConfig::remember_forgotten_remote_machine(
        crate::config::PersistedMachineRegistration {
            machine_id: "machine-expired".to_string(),
            approved: true,
            last_seen_ms: expired_at,
            display_name: Some("ancient-mac".to_string()),
            directory: Some(directory),
            ..Default::default()
        },
        expired_at,
    )
    .expect("persist expired forgotten entry");
    let expired_err = restarted
        .dispatch(LocalDaemonRequest::ApproveRemoteMachine(
            crate::local::ApproveRemoteMachineRequest {
                machine_ref: "machine-expired".to_string(),
                forgotten_only: true,
            },
        ))
        .expect_err("forgotten entry past 24h window must be refused");
    assert!(
        expired_err
            .to_string()
            .contains("was forgotten on this kernel"),
        "unexpected error: {expired_err}"
    );
}

#[test]
fn forgotten_pending_machine_unlinked_by_directory_stays_pending_after_undo() {
    crate::test_support::isolated_env_test!();
    let now_ms = crate::session::unix_epoch_ms();
    let two_hours_ago = now_ms.saturating_sub(2 * 60 * 60 * 1000);
    let directory = "https://cloud.test/account/realm".to_string();
    DaemonConfig::update_machine_registry(|registry| {
        registry.push(crate::config::PersistedMachineRegistration {
            machine_id: "machine-pending-unlinked".to_string(),
            approved: false,
            last_seen_ms: two_hours_ago,
            display_name: Some("pending-mac".to_string()),
            directory: Some(directory.clone()),
            public_key_thumbprint: None,
            paired_at_ms: None,
        });
    })
    .expect("persist pending machine");

    let harness = LocalRouterTestHarness::with_config(DaemonConfig::for_tests());
    // Two directory reads without the machine mark it unlinked; forget_unlinked drops it and
    // records it in the 24-hour forgotten_machines Undo list.
    let unlinked = harness.with_app_mut(|app| {
        let store = app.remote_relay_inventory_projection_store();
        store.record_directory_machines(&directory, Some(std::collections::BTreeSet::new()));
        store.record_directory_machines(&directory, Some(std::collections::BTreeSet::new()));
        let ids = [String::from("machine-pending-unlinked")];
        store.gone_machines(&directory, ids.iter())
    });
    assert!(unlinked.contains("machine-pending-unlinked"));
    DaemonConfig::update_machine_presence(|registry, forgotten| {
        let dropped =
            crate::runtime::machine_presence::forget_unlinked(registry, &directory, &unlinked);
        for entry in dropped {
            crate::config::record_forgotten_machine_in(forgotten, entry, now_ms);
        }
        crate::config::prune_forgotten_machines_in(forgotten, registry, now_ms);
    })
    .expect("forget unlinked pending machine");
    assert!(DaemonConfig::machine_registry_entries().is_empty());

    // Undo (forgotten_only: true) must restore the machine with its original Pending state,
    // never auto-approving a machine that was never approved.
    match harness
        .dispatch(LocalDaemonRequest::ApproveRemoteMachine(
            crate::local::ApproveRemoteMachineRequest {
                machine_ref: "machine-pending-unlinked".to_string(),
                forgotten_only: true,
            },
        ))
        .expect("undo of unlinked pending machine must succeed")
    {
        LocalDaemonResponse::RemoteMachineApproved { machine } => {
            assert_eq!(machine.machine_id, "machine-pending-unlinked");
            assert_eq!(
                machine.trust_status,
                crate::local::RemoteMachineTrustStatus::Pending
            );
            assert!(machine.pending);
        }
        other => panic!("unexpected response: {other:?}"),
    }

    let restored = DaemonConfig::machine_registry_entries()
        .into_iter()
        .find(|entry| entry.machine_id == "machine-pending-unlinked")
        .expect("restored pending machine must be persisted");
    assert!(
        !restored.approved,
        "Undo must preserve approved=false for a machine that was never approved"
    );
}
