// SPDX-License-Identifier: AGPL-3.0-only
//! Pure Cloud relay client-token and kernel-connection helpers (no `relay_client` dependency).

use crate::error::DaemonError;
use crate::local::{
    CloudRelayProfile, CloudRelayRuntimeToken, IssueCloudRelayClientTokenRequest,
    KernelClientConnection, LocalDaemonResponse,
};
use crate::runtime::cloud_api_client::{
    cloud_profile_from_persisted, issue_cloud_terminal_client_token, CloudTerminalClientOptions,
};
use crate::runtime::cloud_relay_control::{relay_token_payload, CLOUD_RELAY_CLIENT_TOKEN_TTL_MS};
use crate::runtime::cloud_relay_profile_store::{
    migrate_legacy_kernel_profile, persist_cloud_profile, required_cloud_relay_profile,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;

/// Why a kernel newer than the web has no relay connection, and what ends it: the older web
/// issues relay tokens without the relay's address.
pub const WEB_OLDER_REASON: &str = "The web is too old";
pub const WEB_OLDER_NEXT_STEP: &str = "Update the web to connect";

/// Use only the fresh response from the enrolled account service. A cached grant
/// or an incoming peer message must never redirect this machine. The destination
/// relay independently verifies the signature and its exact audience.
pub fn issued_route(
    issued: &crate::runtime::cloud_api_client::CloudRuntimeTokenResponse,
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<(String, u64), DaemonError> {
    let invalid = || DaemonError::LocalTransport {
        operation: "read issued Cloud relay grant",
        message: "Cloud issued an invalid relay address, realm or expiry. Retry the connection."
            .into(),
    };
    let claims = relay_token_payload(&issued.token).ok_or_else(invalid)?;
    if claims["realm_id"].as_str() != Some(profile.realm_id.as_str()) || profile.realm_id.is_empty()
    {
        return Err(invalid());
    }
    if claims.get("aud").is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "read issued Cloud relay grant",
            message: format!("{WEB_OLDER_REASON}. {WEB_OLDER_NEXT_STEP}."),
        });
    }
    let audience = claims["aud"].as_str().ok_or_else(invalid)?;
    let url =
        chariox_relay::auth::AccountIssuer::parse_audience(audience).map_err(|_| invalid())?;
    if url.as_str() != audience {
        return Err(invalid());
    }
    let expiry = claims["exp"]
        .as_u64()
        .and_then(|seconds| seconds.checked_mul(1_000))
        .filter(|ms| *ms > crate::session::unix_epoch_ms())
        .ok_or_else(invalid)?;
    Ok((url.into(), expiry))
}

pub async fn execute_issue_cloud_relay_client_token_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: IssueCloudRelayClientTokenRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (profile, token) =
        issue_cloud_relay_client_token(runtime_state, config_projection, request).await?;
    Ok(LocalDaemonResponse::CloudRelayClientTokenIssued { profile, token })
}

/// How a client reaches `kernel`: the hosted relay with a fresh key-bound token,
/// or the configured self-hosted relay. Shared by terminals and the machine gateway.
pub async fn kernel_client_connection(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    kernel: &chariox_relay::protocol::RelayKernelPresence,
    client_id: Option<String>,
    session_id: Option<String>,
    public_key_thumbprint: Option<String>,
) -> Result<KernelClientConnection, DaemonError> {
    let target_daemon_alias = relay_kernel_target_alias(kernel);
    let config = config_projection.snapshot();
    let connection = if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
    {
        let client_id = client_id.unwrap_or_else(|| format!("chariox-cli-{}", std::process::id()));
        let (_, token) = issue_cloud_relay_client_token(
            runtime_state,
            config_projection,
            IssueCloudRelayClientTokenRequest {
                // The relay authenticates scoped client tokens against the
                // connect target id before alias, so scope resolved kernel
                // connections to the exact kernel id.
                target_daemon_alias: kernel.kernel_id.clone(),
                client_id,
                session_id,
                public_key_thumbprint,
            },
        )
        .await?;
        KernelClientConnection {
            relay_url: token.relay_url,
            relay_token: token.relay_token,
            target_daemon_id: Some(kernel.kernel_id.clone()),
            target_daemon_alias: Some(target_daemon_alias),
            token_expires_at: Some(token.token_expires_at),
            machine_id: Some(kernel.machine_id.clone()),
            kernel_id: Some(kernel.kernel_id.clone()),
        }
    } else {
        let relay_url = config.relay_url.clone().ok_or_else(|| DaemonError::LocalTransport {
            operation: "kernel client connection resolve",
            message: "relay is not configured; connect the kernel to a relay before selecting another peer as session owner".to_string(),
        })?;
        let relay_token = config.relay_token.clone().ok_or_else(|| DaemonError::LocalTransport {
            operation: "kernel client connection resolve",
            message: "relay token is not configured; connect the kernel to a relay before selecting another peer as session owner".to_string(),
        })?;
        KernelClientConnection {
            relay_url,
            relay_token,
            target_daemon_id: Some(kernel.kernel_id.clone()),
            target_daemon_alias: Some(target_daemon_alias),
            token_expires_at: None,
            machine_id: Some(kernel.machine_id.clone()),
            kernel_id: Some(kernel.kernel_id.clone()),
        }
    };
    Ok(connection)
}

async fn issue_cloud_relay_client_token(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: IssueCloudRelayClientTokenRequest,
) -> Result<(CloudRelayProfile, CloudRelayRuntimeToken), DaemonError> {
    let required_public_key_thumbprint = request.public_key_thumbprint.clone();
    migrate_legacy_kernel_profile(runtime_state, config_projection).await?;
    let mut profile = required_cloud_relay_profile(config_projection)?;
    let (requested_client_id, options) = terminal_client_issuance(&profile, &request);
    let target = request.target_daemon_alias.as_str();
    let (client_id, issued) =
        match issue_cloud_terminal_client_token(&profile, requested_client_id, target, options)
            .await
        {
            Ok(issued) => issued,
            Err(error) => {
                // A refused receiving terminal grant does not revoke the issuer.
                return Err(DaemonError::RelayTransport {
                    operation: "issue Cloud terminal client token",
                    code: "cloud_request_failed".into(),
                    retryable: crate::runtime::cloud_api_client::cloud_error_is_retryable(&error),
                    message: error.to_string(),
                });
            }
        };
    if let Some(public_key_thumbprint) = required_public_key_thumbprint.as_deref() {
        require_cloud_relay_token_key_binding(&issued.token, public_key_thumbprint)?;
    }
    let (relay_url, _) = issued_route(&issued, &profile)?;
    if profile.kernel_credential.is_none()
        && required_public_key_thumbprint.is_none()
        && profile.client_id.as_deref() != Some(client_id.as_str())
    {
        profile.client_id = Some(client_id);
        profile = persist_cloud_profile(runtime_state, profile).await?;
    }
    // A client grant is independent of the machine's own pending renewal.
    let token = CloudRelayRuntimeToken {
        relay_url,
        relay_token: issued.token,
        token_expires_at: issued.expires_at,
    };
    // The public DTO excludes issuer credentials by construction.
    Ok((cloud_profile_from_persisted(&profile), token))
}

pub fn terminal_client_issuance<'a>(
    profile: &'a crate::config::PersistedCloudRelayProfile,
    request: &'a IssueCloudRelayClientTokenRequest,
) -> (&'a str, CloudTerminalClientOptions) {
    // A keyed terminal is already paired. Renew its exact subject and keep
    // revocation authoritative; never re-pair it or replace the kernel login ID.
    let keyed = request.public_key_thumbprint.is_some();
    (
        if keyed {
            request.client_id.as_str()
        } else {
            profile.client_id.as_deref().unwrap_or(&request.client_id)
        },
        CloudTerminalClientOptions {
            pair_account_client: !keyed && profile.client_id.is_none(),
            ttl_ms: Some(CLOUD_RELAY_CLIENT_TOKEN_TTL_MS),
            session_id: if profile.kernel_credential.is_some() {
                None
            } else {
                request.session_id.clone()
            },
            public_key_thumbprint: request.public_key_thumbprint.clone(),
            ..CloudTerminalClientOptions::default()
        },
    )
}

pub fn require_cloud_relay_token_key_binding(
    relay_token: &str,
    expected_thumbprint: &str,
) -> Result<(), DaemonError> {
    let actual_thumbprint = relay_token_payload(relay_token).and_then(|claims| {
        claims
            .get("public_key_thumbprint")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    });
    if actual_thumbprint.as_deref() == Some(expected_thumbprint) {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "issue key-bound cloud relay token",
        message: "Cloud relay returned a token that is not bound to the requested CLI public key"
            .to_string(),
    })
}

pub fn relay_kernel_target_alias(kernel: &chariox_relay::protocol::RelayKernelPresence) -> String {
    kernel
        .relay_alias
        .clone()
        .or_else(|| kernel.kernel_alias.clone())
        .unwrap_or_else(|| kernel.kernel_id.clone())
}
