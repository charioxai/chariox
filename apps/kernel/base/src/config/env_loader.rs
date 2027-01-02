// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::error::DaemonError;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

use super::identity::{
    load_or_create_runtime_identity, load_retained_slice_identity,
    protected_slice_identity_required,
};
use super::{
    default_os_name, load_user_config_from_path, parse_kernel_runtime_role,
    parse_remote_lease_capacity,
    persisted_daemon::{load_persisted_relay_config, PersistedCloudRelayProfile},
    DaemonConfig, KernelRuntimeRole, DEFAULT_RELAY_HEARTBEAT_MS,
};

pub fn kernel_listen_address() -> (String, u16) {
    let host = env::var("CHARIOX_KERNEL_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = env::var("CHARIOX_KERNEL_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(43118);
    (host, port)
}

impl DaemonConfig {
    pub fn load_from_env() -> Result<Self, DaemonError> {
        Self::load_from_env_with_identity_loader(|host, port| {
            if protected_slice_identity_required() {
                load_retained_slice_identity(host, port)
                    .unwrap_or_else(|message| panic!("{message}"))
            } else {
                load_or_create_runtime_identity(host, port)
            }
        })
    }

    pub fn load_from_env_with_identity_loader(
        load_identity: impl FnOnce(&str, u16) -> super::identity::RuntimeIdentity,
    ) -> Result<Self, DaemonError> {
        let user_config_path = Self::default_user_config_path();
        let user_config = load_user_config_from_path(&user_config_path);
        let (kernel_websocket_host, kernel_websocket_port) = kernel_listen_address();
        let runtime_mcp_port = env::var("CHARIOX_MCP_PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok());
        let runtime_identity = load_identity(&kernel_websocket_host, kernel_websocket_port);
        let persisted_config = load_persisted_relay_config();
        let persisted_cloud_relay = persisted_config
            .as_ref()
            .and_then(|config| config.cloud_relay.clone());
        let env_cloud_relay = load_env_cloud_relay_profile();
        let env_relay_url = env::var("CHARIOX_RELAY_URL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let env_relay_token = env::var("CHARIOX_RELAY_TOKEN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let env_relay_configured = env_relay_url.is_some() || env_relay_token.is_some();
        let daemon_id = daemon_id_override().unwrap_or_else(|| runtime_identity.daemon_id.clone());
        let chosen_machine_name = super::machine_name::load(&daemon_id);
        let event_delivery_environment_id = env::var("CHARIOX_EVENT_ENVIRONMENT_ID")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| daemon_id.clone());
        let env_event_delivery_url = env::var("CHARIOX_AEDS_URL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let env_event_registry_url = env::var("CHARIOX_EVENT_REGISTRY_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty());
        let event_service_env_override =
            env_event_delivery_url.is_some() || env_event_registry_url.is_some();
        let accept_remote_leases = env::var("CHARIOX_ACCEPT_REMOTE_LEASES")
            .ok()
            .map(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .or(user_config.relay.accept_remote_leases)
            .unwrap_or(true);
        let role_value = env::var("CHARIOX_KERNEL_RUNTIME_ROLE").ok();
        let (kernel_runtime_role, kernel_runtime_role_parse_error) =
            match parse_kernel_runtime_role(role_value.as_deref()) {
                Ok(role) => (role, None),
                Err(error) => (KernelRuntimeRole::General, Some(error)),
            };
        let capacity_value = env::var("CHARIOX_REMOTE_LEASE_CAPACITY").ok();
        let (remote_lease_capacity, remote_lease_capacity_parse_error) =
            match parse_remote_lease_capacity(capacity_value.as_deref()) {
                Ok(capacity) => (capacity, None),
                Err(error) => (None, Some(error)),
            };
        let home_caller = env::var("CHARIOX_LEASE_WORKER_HOME_CALLER")
            .ok()
            .map(|value| serde_json::from_str(&value))
            .transpose();
        let lease_worker_home_caller_parse_error = home_caller.is_err();
        let mut loaded = Self {
            lease_worker_home_caller: home_caller.unwrap_or(None),
            lease_worker_home_caller_parse_error,
            room_environment_worker_binding: super::RoomEnvironmentWorkerBinding::from_environment(
            ),
            user_config_path,
            user_config,
            #[cfg(all(any(test, feature = "test-support"), unix))]
            test_no_ask_directory_sync_error: false,
            publication_control_state_root: env::var_os("CHARIOX_PUBLICATION_CONTROL_STATE_DIR")
                .map(PathBuf::from),
            // Clients discover the retained endpoint identity in the kernel registry,
            // including workers that announce a distinct canonical slice reference.
            local_socket_path: env::var_os("CHARIOX_DAEMON_SOCKET")
                .map(PathBuf::from)
                .unwrap_or_else(|| Self::default_local_socket_path(&runtime_identity.daemon_id)),
            kernel_websocket_host,
            kernel_websocket_port,
            kernel_websocket_queue_capacity: env::var("CHARIOX_KERNEL_QUEUE_CAPACITY")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(128),
            kernel_websocket_write_delay_ms: env::var("CHARIOX_KERNEL_WRITE_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(super::DEFAULT_KERNEL_WEBSOCKET_WRITE_DELAY_MS),
            runtime_mcp_host: env::var("CHARIOX_MCP_HOST")
                .unwrap_or_else(|_| "127.0.0.1".to_string()),
            runtime_mcp_port: runtime_mcp_port.unwrap_or(43120),
            runtime_mcp_port_explicit: runtime_mcp_port.is_some(),
            session_history_root_default: env::var_os("CHARIOX_SESSION_HISTORY_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(Self::default_session_history_root),
            session_history_read_delay_ms: env::var("CHARIOX_SESSION_HISTORY_READ_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0),
            operational_history_read_delay_ms: env::var(
                "CHARIOX_OPERATIONAL_HISTORY_READ_DELAY_MS",
            )
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0),
            provider_catalog_read_delay_ms: env::var("CHARIOX_PROVIDER_CATALOG_READ_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0),
            provider_process_list_delay_ms: env::var("CHARIOX_PROVIDER_PROCESS_LIST_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0),
            provider_process_idle_ttl_ms: env::var("CHARIOX_PROVIDER_PROCESS_IDLE_TTL_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(300_000),
            provider_process_orphan_ttl_ms: env::var("CHARIOX_PROVIDER_PROCESS_ORPHAN_TTL_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(30_000),
            provider_runtime_init_delay_ms: env::var("CHARIOX_PROVIDER_RUNTIME_INIT_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0),
            daemon_id,
            host_machine_id: runtime_identity.machine_id.clone(),
            chosen_machine_name,
            #[cfg(any(test, feature = "test-support"))]
            machine_name_for_tests: None,
            #[cfg(any(test, feature = "test-support"))]
            duplex_voice_endpoint_overrides_for_tests: std::collections::HashMap::new(),
            test_state_root: None,
            os_name: env::var("CHARIOX_OS_NAME")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(default_os_name),
            relay_url: env_relay_url
                .or_else(|| persisted_config.clone().and_then(|config| config.relay_url)),
            relay_token: env_relay_token.or_else(|| {
                persisted_config
                    .clone()
                    .and_then(|config| config.relay_token)
            }),
            managed_slice_relay_recovery_token: persisted_config
                .as_ref()
                .and_then(|config| config.managed_slice_relay_recovery_token.clone()),
            managed_slice_relay_owner_public_key: env::var(
                "CHARIOX_MANAGED_SLICE_RELAY_OWNER_PUBLIC_KEY",
            )
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                persisted_config
                    .as_ref()
                    .and_then(|config| config.managed_slice_relay_owner_public_key.clone())
            }),
            cloud_relay: if env_relay_configured {
                env_cloud_relay
            } else {
                env_cloud_relay.or(persisted_cloud_relay)
            },
            cloud_store_url: None,
            cloud_sign_in_origin: cloud_sign_in_origin(env::var("CHARIOX_CLOUD_API_URL").ok()),
            persisted_cloud_kernel_id: None,
            former_cloud_kernel_id: None,
            signed_out_owner_user_id: None,
            relay_public_key: runtime_identity.relay_public_key,
            relay_private_key: runtime_identity.relay_private_key,
            relay_heartbeat_ms: env::var("CHARIOX_RELAY_HEARTBEAT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(DEFAULT_RELAY_HEARTBEAT_MS),
            event_delivery_url: env_event_delivery_url,
            event_delivery_environment_id,
            event_registry_url: env_event_registry_url,
            event_service_env_override,
            cloud_event_service_api_url: None,
            cloud_event_delivery_url: None,
            cloud_event_registry_url: None,
            event_generator_management_targets: load_event_generator_management_targets(),
            relay_request_timeout_ms: env::var("CHARIOX_RELAY_REQUEST_TIMEOUT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(60_000),
            room_agent_tools: true,
            accept_remote_leases,
            kernel_runtime_role,
            remote_lease_capacity,
            kernel_runtime_role_parse_error,
            remote_lease_capacity_parse_error,
            os_user: env::var("USER")
                .or_else(|_| env::var("USERNAME"))
                .unwrap_or_else(|_| "unknown".to_string()),
        };
        loaded.try_load_kernel_cloud_state(env_relay_configured)?;
        Ok(loaded)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EventGeneratorManagementTargetInput {
    url: String,
}

fn load_event_generator_management_targets(
) -> BTreeMap<String, super::EventGeneratorManagementTarget> {
    let encoded = env::var("CHARIOX_AEGS_MANAGEMENT_TARGETS_JSON")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            env::var_os("CHARIOX_AEGS_MANAGEMENT_TARGETS_FILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .map(|path| {
                    fs::read_to_string(&path).unwrap_or_else(|error| {
                        panic!(
                            "failed to read CHARIOX_AEGS_MANAGEMENT_TARGETS_FILE {}: {error}",
                            path.display()
                        )
                    })
                })
        });
    let Some(encoded) = encoded else {
        return BTreeMap::new();
    };
    parse_event_generator_management_targets(&encoded).unwrap_or_else(|error| {
        panic!("invalid AEGS management targets: {error}");
    })
}

fn parse_event_generator_management_targets(
    encoded: &str,
) -> Result<BTreeMap<String, super::EventGeneratorManagementTarget>, String> {
    let values: BTreeMap<String, EventGeneratorManagementTargetInput> =
        serde_json::from_str(encoded).map_err(|error| format!("invalid JSON: {error}"))?;
    let mut targets = BTreeMap::new();
    for (raw_generator_id, value) in values {
        let generator_id =
            crate::event_connection::canonical_event_generator_id(raw_generator_id.trim());
        if generator_id.is_empty() {
            return Err("generator ID must not be empty".to_string());
        }
        let url = value.url.trim().trim_end_matches('/').to_string();
        let loopback_http = url
            .strip_prefix("http://")
            .and_then(|authority| authority.split('/').next())
            .and_then(|authority| authority.rsplit_once(':'))
            .is_some_and(|(host, port)| {
                matches!(host, "127.0.0.1" | "localhost") && port.parse::<u16>().is_ok()
            });
        let remote_https = url
            .strip_prefix("https://")
            .and_then(|authority| authority.split('/').next())
            .is_some_and(|authority| !authority.is_empty());
        if !loopback_http && !remote_https {
            return Err(format!(
                "target {generator_id} must use HTTPS or loopback HTTP"
            ));
        }
        if targets
            .insert(
                generator_id.clone(),
                super::EventGeneratorManagementTarget {
                    url,
                    registry_discovered: false,
                },
            )
            .is_some()
        {
            return Err(format!("duplicate target {generator_id}"));
        }
    }
    Ok(targets)
}

/// A protected slice boots from its retained keys and machine identity, never
/// from ambient identity. A local Docker slice worker is named on the relay by
/// the provisioner's canonical per-creation ref, scoped to the owning Machine,
/// and the home discovers and routes to the worker by that exact ref. Accept
/// only that form, for the provisioned owner Machine; any other value keeps
/// the retained kernel id.
pub fn daemon_id_override() -> Option<String> {
    let daemon_id = env::var("CHARIOX_DAEMON_ID").ok()?;
    if protected_slice_identity_required() {
        let owner_machine_id = env::var("CHARIOX_SLICE_OWNER_MACHINE_ID").unwrap_or_default();
        return crate::slice::machine_scoped_slice_worker_ref(&daemon_id, owner_machine_id.trim())
            .then_some(daemon_id);
    }
    (!daemon_id.trim().is_empty()).then_some(daemon_id)
}

fn load_env_cloud_relay_profile() -> Option<PersistedCloudRelayProfile> {
    let payload = env::var("CHARIOX_CLOUD_RELAY_CONFIG_JSON").ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&payload).ok()?;
    let profile_value = value.get("cloud_relay").cloned().unwrap_or(value);
    serde_json::from_value::<PersistedCloudRelayProfile>(profile_value)
        .ok()
        .map(PersistedCloudRelayProfile::canonicalized)
}

#[cfg(test)]
mod tests {
    use super::parse_event_generator_management_targets;

    #[test]
    fn event_generator_management_targets_allow_https_and_loopback_http() {
        let targets = parse_event_generator_management_targets(
            r#"{
                "dev.chariox.dummy": {
                    "url": "http://127.0.0.1:43132/"
                },
                "dev.chariox.github": {
                    "url": "https://events.example.test/github"
                }
            }"#,
        )
        .unwrap();
        assert_eq!(targets["dev.chariox.dummy"].url, "http://127.0.0.1:43132");
        assert_eq!(
            targets["dev.chariox.github"].url,
            "https://events.example.test/github"
        );
    }

    #[test]
    fn event_generator_management_targets_migrate_removed_publisher_namespace() {
        let targets = parse_event_generator_management_targets(
            r#"{
                "dev.arroba.github": {
                    "url": "https://events.example.test/github"
                }
            }"#,
        )
        .expect("renamed target should migrate");

        assert!(targets.contains_key("dev.chariox.github"));
        assert!(!targets.contains_key("dev.arroba.github"));
    }

    #[test]
    fn event_generator_management_targets_reject_remote_plaintext() {
        let error = parse_event_generator_management_targets(
            r#"{
                "dev.chariox.github": {
                    "url": "http://events.example.test:43132"
                }
            }"#,
        )
        .unwrap_err();
        assert!(error.contains("HTTPS or loopback HTTP"));
    }

    #[test]
    fn event_generator_management_targets_reject_operator_tokens() {
        let error = parse_event_generator_management_targets(
            r#"{
                "dev.chariox.github": {
                    "url": "https://events.example.test/github",
                    "token": "operator-token"
                }
            }"#,
        )
        .unwrap_err();
        assert!(error.contains("unknown field `token`"), "{error}");
    }
}

fn cloud_sign_in_origin(configured: Option<String>) -> Option<String> {
    let configured = configured.filter(|value| !value.trim().is_empty())?;
    let origin = crate::boundary_helpers::paired_cloud_origin(configured.trim());
    if origin.is_none() {
        tracing::warn!(
            "CHARIOX_CLOUD_API_URL is not an https address; the local page cannot sign in to Cloud"
        );
    }
    origin
}

#[cfg(test)]
#[test]
fn the_local_page_signs_in_only_at_a_web_origin() {
    let origin = |value: &str| cloud_sign_in_origin(Some(value.into()));
    assert_eq!(
        origin(" https://cloud.example.test/ ").as_deref(),
        Some("https://cloud.example.test")
    );
    assert_eq!(origin("http://cloud.example.test"), None);
    assert_eq!(origin("cloud.example.test"), None);
    assert_eq!(origin(" "), None);
    assert_eq!(cloud_sign_in_origin(None), None);
}
