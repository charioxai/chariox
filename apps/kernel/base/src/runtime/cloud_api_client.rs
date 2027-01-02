// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod relay_metadata;
pub use relay_metadata::{
    relay_metadata_discovery_config, relay_metadata_discovery_config_for,
    relay_metadata_discovery_config_granting, relay_metadata_discovery_config_to_find,
    SearchGrants,
};
use serde::Deserialize;

use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::CloudRelayProfile;
use crate::runtime::cloud_relay_control::CLOUD_RELAY_RUNTIME_TOKEN_TTL_MS;

mod account_kernels;
pub use account_kernels::{
    list_account_kernels, undo_unlink_account_kernel, unlink_account_kernel,
};

pub mod account_client_token;
pub use account_client_token::issue_cloud_account_client_runtime_token;

mod device_poll;
pub mod gate;
mod http;
pub use device_poll::post_cloud_device_poll;
pub use gate::{
    acquire_cloud_http_slot, acquire_cloud_http_slot_blocking_timeout,
    acquire_cloud_http_slot_with_options, cloud_address_key, cloud_http_observer_middleware,
    coalesce_key_for_cloud_path, extract_429_retry_after, observe_cloud_http_result,
    priority_for_cloud_path, run_cloud_ureq_blocking_with_429_retry, run_cloud_ureq_with_429_retry,
    shared_cloud_http_gate, CloudHttpAcquireError, CloudHttpGate, CloudHttpGateSnapshot,
    CloudHttpPriority, CloudHttpRequestOptions, CloudHttpSlotGuard, CLOUD_HTTP_MAX_429_RETRIES,
    CLOUD_HTTP_MAX_429_RETRY_WAIT, CLOUD_HTTP_MAX_QUEUED_BACKGROUND,
    CLOUD_HTTP_MAX_QUEUED_IMMEDIATE, CLOUD_HTTP_REQUESTS_PER_MINUTE,
    CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE, CLOUD_HTTP_WINDOW,
};
pub use http::{
    acquire_failure, cloud_error_code, cloud_error_is_refusal, cloud_error_is_retryable,
    cloud_error_reason, cloud_url_component, get_cloud_kernel_directory, is_stale_cloud_link_error,
    normalize_cloud_api_url, post_cloud_acknowledged, post_cloud_acknowledged_outcome,
    post_cloud_json, post_cloud_json_authenticated, post_cloud_json_with_priority_and_timeout,
    post_cloud_json_with_timeout, reset_cloud_json_agent, AcquireFailure,
    CloudAcknowledgementOutcome, CLOUD_PRESENCE_REQUEST_TIMEOUT, CLOUD_RELAY_TOKEN_REQUEST_TIMEOUT,
};
mod pairing;
mod phone_sign_ins;
pub use pairing::request_account_pairing_token;
pub use phone_sign_ins::{
    clear_phone_sign_in_notice, decide_phone_code, end_phone_sign_in, read_phone_sign_in_notices,
    read_phone_signing_in, set_phone_permission, show_phone_code, sign_out_at_the_phone,
    PhoneSignInNotice,
};
mod gateway_client;
mod terminal_client;
pub use gateway_client::register_cloud_gateway_client;
pub use terminal_client::{issue_cloud_terminal_client_token, CloudTerminalClientOptions};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDeviceStartResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_at: String,
    pub interval_seconds: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDevicePollResponse {
    pub status: String,
    pub interval_seconds: Option<u64>,
    pub expires_at: Option<String>,
    pub profile: Option<CloudDeviceProfileResponse>,
    pub kernel_credential: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDeviceProfileResponse {
    pub email: String,
    pub account_id: String,
    pub user_id: String,
    pub account_slug: String,
    pub realm_id: String,
    pub relay_url: String,
    pub issuer_id: String,
    pub machine_id: Option<String>,
    pub kernel_id: Option<String>,
    pub public_key_thumbprint: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPairingTokenResponse {
    pub token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRuntimeTokenResponse {
    pub token: String,
    pub expires_at: String,
    #[serde(default)]
    pub store_url: Option<String>,
    #[serde(default)]
    pub direct_lease_public_key: Option<String>,
}

pub const MANAGED_SLICE_RELAY_RUNTIME_ACTIONS: [&str; 5] = [
    "daemon.register",
    "daemon.heartbeat",
    "packet.route",
    "peer.request",
    "peer.event",
];
pub const MANAGED_SLICE_RELAY_RECOVERY_ACTIONS: [&str; 3] =
    ["daemon.register", "daemon.heartbeat", "peer.request"];
pub const MANAGED_SLICE_RELAY_BOOTSTRAP_TOKEN_TTL_MS: u64 = 30 * 60_000;
pub const MANAGED_SLICE_RELAY_DISCOVERY_TOKEN_TTL_MS: u64 = 60_000;
pub const MANAGED_SLICE_RELAY_RECOVERY_TOKEN_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

#[derive(Debug)]
pub struct CloudRuntimeTokenRequestOptions {
    pub ttl_ms: Option<u64>,
    pub allowed_actions: Option<Vec<String>>,
    pub allowed_targets: Option<Vec<String>>,
    pub allow_unpaired_client_subject: bool,
    pub client_id: Option<String>,
    pub machine_id: Option<String>,
    pub session_id: Option<String>,
    pub public_key_thumbprint: Option<String>,
    /// Defaults to `Background` so periodic/automatic relay token renewals and
    /// discovery tokens never spend the 10 reserved person-action slots.
    /// Explicit user-triggered connect/pairing callers opt into `Immediate`.
    pub priority: CloudHttpPriority,
}

impl Default for CloudRuntimeTokenRequestOptions {
    fn default() -> Self {
        Self {
            ttl_ms: None,
            allowed_actions: None,
            allowed_targets: None,
            allow_unpaired_client_subject: false,
            client_id: None,
            machine_id: None,
            session_id: None,
            public_key_thumbprint: None,
            priority: CloudHttpPriority::Background,
        }
    }
}

pub async fn issue_cloud_runtime_token(
    profile: &PersistedCloudRelayProfile,
    subject: &str,
    subject_kind: &str,
    options: CloudRuntimeTokenRequestOptions,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    let mut body = serde_json::Map::new();
    if let Some(kernel_credential) = profile.kernel_credential.clone() {
        body.insert(
            "kernelCredential".to_string(),
            serde_json::Value::String(kernel_credential),
        );
    } else if let Some(machine_credential) = profile.machine_credential.clone() {
        body.insert(
            "machineCredential".to_string(),
            serde_json::Value::String(machine_credential),
        );
    } else if let Some(session_token) = profile.cloud_session_token.clone() {
        body.insert(
            "sessionToken".to_string(),
            serde_json::Value::String(session_token),
        );
    }
    body.insert(
        "accountId".to_string(),
        serde_json::Value::String(profile.account_id.clone()),
    );
    body.insert(
        "subject".to_string(),
        serde_json::Value::String(subject.to_string()),
    );
    body.insert(
        "subjectKind".to_string(),
        serde_json::Value::String(subject_kind.to_string()),
    );
    body.insert(
        "realmId".to_string(),
        serde_json::Value::String(profile.realm_id.clone()),
    );
    body.insert(
        "ttlMs".to_string(),
        serde_json::Value::Number(serde_json::Number::from(
            options.ttl_ms.unwrap_or(CLOUD_RELAY_RUNTIME_TOKEN_TTL_MS),
        )),
    );
    body.insert(
        "userId".to_string(),
        serde_json::Value::String(profile.user_id.clone()),
    );
    if options.allow_unpaired_client_subject {
        body.insert(
            "allowUnpairedClientSubject".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    let priority = options.priority;
    if let Some(allowed_actions) = options.allowed_actions {
        body.insert(
            "allowedActions".to_string(),
            serde_json::to_value(allowed_actions).map_err(|error| DaemonError::LocalTransport {
                operation: "encode cloud relay token request",
                message: error.to_string(),
            })?,
        );
    }
    if let Some(allowed_targets) = options.allowed_targets {
        body.insert(
            "allowedTargets".to_string(),
            serde_json::to_value(allowed_targets).map_err(|error| DaemonError::LocalTransport {
                operation: "encode cloud relay token request",
                message: error.to_string(),
            })?,
        );
    }
    if let Some(client_id) = options.client_id {
        body.insert("clientId".to_string(), serde_json::Value::String(client_id));
    }
    if let Some(machine_id) = options.machine_id {
        body.insert(
            "machineId".to_string(),
            serde_json::Value::String(machine_id),
        );
    }
    if let Some(session_id) = options.session_id {
        body.insert(
            "sessionId".to_string(),
            serde_json::Value::String(session_id),
        );
    }
    if let Some(public_key_thumbprint) = options.public_key_thumbprint {
        body.insert(
            "publicKeyThumbprint".to_string(),
            serde_json::Value::String(public_key_thumbprint),
        );
    }
    post_cloud_json_with_priority_and_timeout(
        profile.api_url.clone(),
        "/relay/token",
        serde_json::Value::Object(body),
        priority,
        CLOUD_RELAY_TOKEN_REQUEST_TIMEOUT,
    )
    .await
}

pub async fn issue_cloud_slice_runtime_token(
    profile: &PersistedCloudRelayProfile,
    slice_kernel_ref: &str,
    owner_kernel_id: &str,
    worker_public_key: Option<&str>,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    let machine_id = profile
        .machine_id
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "issue cloud slice relay token",
            message: "hosted slice relay requires a paired machine identity".to_string(),
        })?;
    if profile.machine_credential.is_none() && profile.kernel_credential.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "issue cloud slice relay token",
            message: "hosted slice relay requires a machine credential".to_string(),
        });
    }
    crate::slice::require_hosted_slice_worker_ref(slice_kernel_ref, &machine_id)?;
    let options = cloud_slice_runtime_token_options(machine_id, owner_kernel_id, worker_public_key);
    issue_cloud_runtime_token(profile, slice_kernel_ref, "kernel", options).await
}

pub async fn issue_cloud_slice_recovery_token(
    profile: &PersistedCloudRelayProfile,
    slice_kernel_ref: &str,
    owner_kernel_id: &str,
    worker_public_key: &str,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    let machine_id = profile
        .machine_id
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "issue cloud slice recovery token",
            message: "hosted slice recovery requires a paired machine identity".to_string(),
        })?;
    if profile.machine_credential.is_none() && profile.kernel_credential.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "issue cloud slice recovery token",
            message: "hosted slice recovery requires a machine credential".to_string(),
        });
    }
    crate::slice::require_hosted_slice_worker_ref(slice_kernel_ref, &machine_id)?;
    issue_cloud_runtime_token(
        profile,
        slice_kernel_ref,
        "kernel",
        cloud_slice_recovery_token_options(machine_id, owner_kernel_id, worker_public_key),
    )
    .await
}

pub async fn issue_cloud_slice_discovery_token(
    profile: &PersistedCloudRelayProfile,
    owner_kernel_ref: &str,
    worker_kernel_ref: &str,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    let machine_id = profile
        .machine_id
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "issue cloud slice discovery token",
            message: "hosted slice discovery requires a paired machine identity".to_string(),
        })?;
    if profile.machine_credential.is_none() && profile.kernel_credential.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "issue cloud slice discovery token",
            message: "hosted slice discovery requires a machine credential".to_string(),
        });
    }
    issue_cloud_runtime_token(
        profile,
        &cloud_slice_discovery_subject(owner_kernel_ref, worker_kernel_ref),
        "client",
        CloudRuntimeTokenRequestOptions {
            public_key_thumbprint: if profile.kernel_credential.is_some() {
                Some(profile_kernel_key(profile)?)
            } else {
                None
            },
            allowed_targets: if profile.kernel_credential.is_some() {
                Some(vec![worker_kernel_ref.to_string()])
            } else {
                None
            },
            ..cloud_slice_discovery_token_options(machine_id)
        },
    )
    .await
}

pub async fn issue_cloud_relay_inventory_discovery_token(
    profile: &PersistedCloudRelayProfile,
    kernel_ref: &str,
    visible_targets: Option<Vec<String>>,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    let machine_id = profile
        .machine_id
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "issue cloud relay inventory discovery token",
            message: "hosted relay inventory discovery requires a paired machine identity"
                .to_string(),
        })?;
    if profile.machine_credential.is_none() && profile.kernel_credential.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "issue cloud relay inventory discovery token",
            message: "hosted relay inventory discovery requires a machine credential".to_string(),
        });
    }
    issue_cloud_runtime_token(
        profile,
        &cloud_relay_inventory_discovery_subject(kernel_ref),
        "client",
        CloudRuntimeTokenRequestOptions {
            public_key_thumbprint: if profile.kernel_credential.is_some() {
                Some(profile_kernel_key(profile)?)
            } else {
                None
            },
            allowed_targets: visible_targets,
            ..cloud_relay_inventory_discovery_token_options(machine_id)
        },
    )
    .await
}

fn profile_kernel_key(profile: &PersistedCloudRelayProfile) -> Result<String, DaemonError> {
    profile
        .kernel_public_key_thumbprint
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "Cloud discovery",
            message: "kernel key pin is missing; enroll this kernel independently".into(),
        })
}

fn cloud_slice_discovery_subject(owner_kernel_ref: &str, worker_kernel_ref: &str) -> String {
    format!("slice-discovery:{owner_kernel_ref}:{worker_kernel_ref}")
}

fn cloud_slice_discovery_token_options(machine_id: String) -> CloudRuntimeTokenRequestOptions {
    CloudRuntimeTokenRequestOptions {
        ttl_ms: Some(MANAGED_SLICE_RELAY_DISCOVERY_TOKEN_TTL_MS),
        allowed_actions: Some(vec!["client.metadata.read".to_string()]),
        allow_unpaired_client_subject: true,
        machine_id: Some(machine_id),
        ..CloudRuntimeTokenRequestOptions::default()
    }
}

fn cloud_relay_inventory_discovery_subject(kernel_ref: &str) -> String {
    format!("relay-inventory:{kernel_ref}")
}

fn cloud_relay_inventory_discovery_token_options(
    machine_id: String,
) -> CloudRuntimeTokenRequestOptions {
    cloud_slice_discovery_token_options(machine_id)
}

fn cloud_slice_runtime_token_options(
    machine_id: String,
    owner_kernel_id: &str,
    worker_public_key: Option<&str>,
) -> CloudRuntimeTokenRequestOptions {
    if let Some(worker_public_key) = worker_public_key {
        CloudRuntimeTokenRequestOptions {
            allowed_actions: Some(
                MANAGED_SLICE_RELAY_RUNTIME_ACTIONS
                    .iter()
                    .map(|action| (*action).to_string())
                    .collect(),
            ),
            allowed_targets: Some(vec![owner_kernel_id.to_string()]),
            machine_id: Some(machine_id),
            public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                worker_public_key,
            )),
            ..CloudRuntimeTokenRequestOptions::default()
        }
    } else {
        // The unkeyed bootstrap token may only register and ask its owner for
        // the key-bound runtime token that replaces it.
        CloudRuntimeTokenRequestOptions {
            ttl_ms: Some(MANAGED_SLICE_RELAY_BOOTSTRAP_TOKEN_TTL_MS),
            allowed_actions: Some(vec![
                "daemon.register".to_string(),
                "daemon.heartbeat".to_string(),
                "peer.request".to_string(),
            ]),
            allowed_targets: Some(vec![owner_kernel_id.to_string()]),
            machine_id: Some(machine_id),
            ..CloudRuntimeTokenRequestOptions::default()
        }
    }
}

fn cloud_slice_recovery_token_options(
    machine_id: String,
    owner_kernel_id: &str,
    worker_public_key: &str,
) -> CloudRuntimeTokenRequestOptions {
    CloudRuntimeTokenRequestOptions {
        ttl_ms: Some(MANAGED_SLICE_RELAY_RECOVERY_TOKEN_TTL_MS),
        allowed_actions: Some(
            MANAGED_SLICE_RELAY_RECOVERY_ACTIONS
                .iter()
                .map(|action| (*action).to_string())
                .collect(),
        ),
        allowed_targets: Some(vec![owner_kernel_id.to_string()]),
        machine_id: Some(machine_id),
        public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
            worker_public_key,
        )),
        ..CloudRuntimeTokenRequestOptions::default()
    }
}

pub fn cloud_profile_from_persisted(profile: &PersistedCloudRelayProfile) -> CloudRelayProfile {
    CloudRelayProfile {
        api_url: profile.api_url.clone(),
        email: profile.email.clone(),
        account_id: profile.account_id.clone(),
        user_id: profile.user_id.clone(),
        account_slug: profile.account_slug.clone(),
        realm_id: profile.realm_id.clone(),
        relay_url: profile.relay_url.clone(),
        issuer_id: profile.issuer_id.clone(),
        client_id: profile.client_id.clone(),
        client_alias: profile.client_alias.clone(),
        machine_id: profile.machine_id.clone(),
        kernel_id: profile.kernel_id.clone(),
        kernel_enrolled: profile
            .kernel_credential
            .as_ref()
            .is_some_and(|v| !v.is_empty()),
        token_expires_at_ms: profile.token_expires_at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The file is Cloud's own approved poll answer; Cloud checks its real answer against the same file.
    #[test]
    fn the_approved_poll_answer_cloud_sends_decodes() {
        let answer: CloudDevicePollResponse = serde_json::from_str(include_str!(
            "../../../tests/cloud-contract/device-poll-approved-response.json"
        ))
        .unwrap();
        assert_eq!(answer.status, "approved");
        assert_eq!(answer.kernel_credential.as_deref(), Some("kcred_synthetic"));
        let profile = answer.profile.unwrap();
        assert_eq!(profile.machine_id.as_deref(), Some("machine-1"));
        assert_eq!(profile.kernel_id.as_deref(), Some("kernel-1"));
        assert_eq!(profile.realm_id, "realm-1");
    }

    #[test]
    fn managed_slice_active_token_request_matches_cloud_runtime_contract() {
        let options = cloud_slice_runtime_token_options(
            "machine-owner".to_string(),
            "kernel-owner",
            Some("worker-public-key"),
        );

        assert_eq!(
            options.allowed_actions,
            Some(
                MANAGED_SLICE_RELAY_RUNTIME_ACTIONS
                    .iter()
                    .map(|action| (*action).to_string())
                    .collect()
            )
        );
        assert_eq!(
            options.allowed_targets,
            Some(vec!["kernel-owner".to_string()])
        );
        assert_eq!(options.machine_id.as_deref(), Some("machine-owner"));
        assert!(!options.allow_unpaired_client_subject);
        assert_eq!(
            options.public_key_thumbprint,
            Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                "worker-public-key"
            ))
        );
    }

    #[test]
    fn managed_slice_bootstrap_token_outlives_the_bounded_broker_operation() {
        let options =
            cloud_slice_runtime_token_options("machine-owner".to_string(), "kernel-owner", None);

        assert_eq!(
            options.ttl_ms,
            Some(MANAGED_SLICE_RELAY_BOOTSTRAP_TOKEN_TTL_MS)
        );
        assert!(options.ttl_ms.unwrap() > 21 * 60_000);
        assert_eq!(
            options.allowed_actions,
            Some(vec![
                "daemon.register".to_string(),
                "daemon.heartbeat".to_string(),
                "peer.request".to_string(),
            ])
        );
        assert_eq!(
            options.allowed_targets,
            Some(vec!["kernel-owner".to_string()])
        );
        assert_eq!(options.public_key_thumbprint, None);
    }

    #[test]
    fn managed_slice_discovery_token_is_short_lived_and_metadata_only() {
        let options = cloud_slice_discovery_token_options("machine-owner".to_string());

        assert_eq!(
            options.ttl_ms,
            Some(MANAGED_SLICE_RELAY_DISCOVERY_TOKEN_TTL_MS)
        );
        assert_eq!(
            options.allowed_actions,
            Some(vec!["client.metadata.read".to_string()])
        );
        assert_eq!(options.machine_id.as_deref(), Some("machine-owner"));
        assert!(options.allow_unpaired_client_subject);
        assert_eq!(options.allowed_targets, None);
        assert_eq!(options.public_key_thumbprint, None);
    }

    #[test]
    fn managed_slice_discovery_subject_is_unique_per_worker() {
        assert_eq!(
            cloud_slice_discovery_subject("kernel-owner", "kernel-worker-a"),
            "slice-discovery:kernel-owner:kernel-worker-a"
        );
        assert_ne!(
            cloud_slice_discovery_subject("kernel-owner", "kernel-worker-a"),
            cloud_slice_discovery_subject("kernel-owner", "kernel-worker-b")
        );
    }

    #[test]
    fn hosted_relay_inventory_uses_a_short_lived_metadata_only_client() {
        let options = cloud_relay_inventory_discovery_token_options("machine-owner".to_string());

        assert_eq!(
            options.ttl_ms,
            Some(MANAGED_SLICE_RELAY_DISCOVERY_TOKEN_TTL_MS)
        );
        assert_eq!(
            options.allowed_actions,
            Some(vec!["client.metadata.read".to_string()])
        );
        assert_eq!(options.machine_id.as_deref(), Some("machine-owner"));
        assert!(options.allow_unpaired_client_subject);
        assert_eq!(options.allowed_targets, None);
        assert_eq!(options.public_key_thumbprint, None);
        assert_eq!(
            cloud_relay_inventory_discovery_subject("kernel-owner"),
            "relay-inventory:kernel-owner"
        );
    }

    #[test]
    fn managed_slice_recovery_token_is_long_lived_but_narrow() {
        let options = cloud_slice_recovery_token_options(
            "machine-owner".to_string(),
            "kernel-owner",
            "worker-public-key",
        );

        assert_eq!(
            options.ttl_ms,
            Some(MANAGED_SLICE_RELAY_RECOVERY_TOKEN_TTL_MS)
        );
        assert_eq!(
            options.allowed_actions,
            Some(
                MANAGED_SLICE_RELAY_RECOVERY_ACTIONS
                    .iter()
                    .map(|action| (*action).to_string())
                    .collect()
            )
        );
        assert_eq!(
            options.allowed_targets,
            Some(vec!["kernel-owner".to_string()])
        );
        assert_eq!(options.machine_id.as_deref(), Some("machine-owner"));
        assert!(options.public_key_thumbprint.is_some());
    }
}

#[cfg(test)]
mod slice_tokens_test;
