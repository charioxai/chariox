use super::*;
use crate::local::{RemoteMachineKernel, RemoteMachinePresence, RemoteMachineRecord};

fn machine(id: &str, alias: Option<&str>, kernels: &[(&str, Option<u32>)]) -> RemoteMachineRecord {
    RemoteMachineRecord {
        directory: None,
        machine_id: id.into(),
        machine_alias: alias.map(Into::into),
        os_machine_name: None,
        machine_name_chosen: false,
        display_name: id.into(),
        trust_status: crate::local::RemoteMachineTrustStatus::Approved,
        presence: RemoteMachinePresence::Online,
        pending: false,
        kernel_count: kernels.len(),
        available_providers: Vec::new(),
        provider_accounts: Vec::new(),
        kernels: kernels
            .iter()
            .map(|(kernel_id, protocol)| RemoteMachineKernel {
                kernel_id: (*kernel_id).into(),
                local_protocol: *protocol,
            })
            .collect(),
    }
}

fn live(id: &str, protocol: u32) -> RelayKernelPresence {
    RelayKernelPresence {
        kernel_id: id.into(),
        machine_id: "m".into(),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        available_providers: Vec::new(),
        provider_accounts: Vec::new(),
        capabilities: Vec::new(),
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: String::new(),
        local_protocol: Some(protocol),
        kernel_started_at_ms: None,
    }
}

// Row 490: the machine list names a relay-refused kernel beside the live ones; only what it
// names that is not live and is too old becomes a listed, update-needed kernel.
#[test]
fn a_machine_names_the_kernels_the_relay_refused_beside_the_live_ones() {
    let current = super::super::update_needed::MINIMUM_TARGET_PROTOCOL;
    let machines = [
        machine(
            "m-pc",
            Some("pc"),
            &[("k-live", Some(current)), ("k-1011", Some(1011))],
        ),
        machine(
            "m-nas",
            None,
            &[("k-silent", None), ("k-reconnecting", Some(current))],
        ),
    ];
    let refused = update_needed_in(&machines, &[live("k-live", current)]);
    let ids: Vec<_> = refused
        .iter()
        .map(|kernel| kernel.kernel_id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["k-1011", "k-silent"],
        "a live kernel and a current one that is merely not live are not refused"
    );
    assert_eq!(refused[0].machine_alias.as_deref(), Some("pc"));
    assert_eq!(refused[0].protocol, Some(1011));
    assert_eq!(refused[1].protocol, None);
}

#[test]
fn relay_inventory_exposes_fresh_linked_kernels_only_for_the_active_cloud_directory() {
    let profile = crate::config::PersistedCloudRelayProfile {
        api_url: "https://api.chariox.test".into(),
        relay_url: "wss://relay.chariox.test".into(),
        account_id: "acct-1".into(),
        realm_id: "realm-1".into(),
        ..Default::default()
    };
    let directory_key =
        crate::transport::relay_discovery::authorization::cloud_directory_key(&profile);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(profile.relay_url.clone());
    config.cloud_relay = Some(profile.clone());
    let config_store = DaemonConfigProjectionStore::new(config.clone());
    let projection = RemoteRelayInventoryProjectionStore::default();
    let source = RelayInventory {
        config: config_store.clone(),
        projection: projection.clone(),
        relay_peer_client: Arc::new(crate::transport::relay_client::ConnectedRelays {
            primary: Arc::new(tokio::sync::RwLock::new(
                crate::transport::relay_client::RelayClientState::default(),
            )),
            slice_private: Default::default(),
        }),
    };

    assert_eq!(source.linked_kernels(), None);

    let pass = projection.begin_live_pass();
    projection.publish_live(
        pass,
        crate::local::RemoteMachineInventory {
            directory: Some(directory_key.clone()),
            ..Default::default()
        },
        Vec::new(),
        Some(["k-1".to_string(), "k-2".to_string()].into()),
    );
    assert_eq!(
        source.linked_kernels(),
        Some(["k-1".to_string(), "k-2".to_string()].into())
    );

    // Switching to a private/self-hosted relay while keeping a retained Cloud profile
    // must not expose hosted Cloud membership.
    let mut private_config = config.clone();
    private_config.relay_url = Some("ws://operator-relay:49100".into());
    config_store.update(private_config);
    assert_eq!(source.linked_kernels(), None);

    // Switching back to a different Cloud account/realm must not reuse the old directory's set.
    let mut other_account = config.clone();
    other_account.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        account_id: "acct-2".into(),
        ..profile
    });
    config_store.update(other_account);
    assert_eq!(source.linked_kernels(), None);

    // Back on the original Cloud profile, a cached/fallback live pass (None) clears it.
    config_store.update(config);
    assert_eq!(
        source.linked_kernels(),
        Some(["k-1".to_string(), "k-2".to_string()].into())
    );
    let fallback_pass = projection.begin_live_pass();
    projection.publish_live(
        fallback_pass,
        crate::local::RemoteMachineInventory {
            directory: Some(directory_key),
            ..Default::default()
        },
        Vec::new(),
        None,
    );
    assert_eq!(source.linked_kernels(), None);
}
