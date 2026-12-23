// SPDX-License-Identifier: AGPL-3.0-only
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::time::timeout;

use crate::config::CloudKernelRemoval;
use crate::error::DaemonError;
use crate::local::{
    CloudRelayProfile, CloudRelayRuntimeToken, ConnectCloudRelayRequest,
    IssueCloudRelayClientTokenRequest, KernelClientConnection, LocalDaemonResponse,
    ResolveKernelClientConnectionRequest,
};
use crate::runtime::cloud_api_client::{
    cloud_profile_from_persisted, issue_cloud_runtime_token, issue_cloud_terminal_client_token,
    CloudRuntimeTokenRequestOptions, CloudTerminalClientOptions,
};
use crate::runtime::cloud_machine_rebind::rebind_machine_if_moved;
use crate::runtime::cloud_relay_control::{
    cloud_kernel_removal_error, cloud_relay_profile_has_runtime_credentials,
    cloud_relay_runtime_token_is_fresh, cloud_runtime_token_subject, relay_token_payload,
    CLOUD_RELAY_CLIENT_TOKEN_TTL_MS,
};
use crate::runtime::cloud_relay_profile_store::{
    clear_cloud_profile_if_stale, migrate_legacy_kernel_profile, persist_cloud_profile,
    record_cloud_kernel_removal, required_cloud_relay_profile,
};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, ProviderCatalogProjectionStore,
    RemoteRelayInventoryProjectionStore,
};
use crate::runtime::remote_relay_inventory::projected_relay_status;
use crate::runtime::state::KernelRuntimeState;
use crate::transport::relay_client::{refresh_remote_inventory_projection, RelayClientState};

const KERNEL_CONNECTION_INVENTORY_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a kernel newer than the web has no relay connection, and what ends it: the older web
/// issues relay tokens without the relay's address.
pub(crate) const WEB_OLDER_REASON: &str = "The web is older than this device";
pub(crate) const WEB_OLDER_NEXT_STEP: &str = "Update the web; it then connects by itself";

/// Use only the fresh response from the enrolled account service. A cached grant
/// or an incoming peer message must never redirect this machine. The destination
/// relay independently verifies the signature and its exact audience.
fn issued_route(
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

fn apply_issued_route(
    profile: &mut crate::config::PersistedCloudRelayProfile,
    issued: &crate::runtime::cloud_api_client::CloudRuntimeTokenResponse,
) -> Result<(), DaemonError> {
    let (url, expiry) = issued_route(issued, profile)?;
    profile.relay_url = url;
    profile.token_expires_at_ms = Some(expiry);
    profile.kernel_removal_pending = false;
    profile.direct_lease_public_key = issued.direct_lease_public_key.clone();
    Ok(())
}

fn parse_advertised_store_url(raw: Option<&str>) -> Option<String> {
    let raw = raw.map(str::trim).filter(|value| !value.is_empty())?;
    match crate::config::store::parse_cloud_store_url(raw) {
        Ok(url) => Some(url),
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "ignoring invalid Cloud-advertised Store URL",
                serde_json::json!({ "error": error.to_string() }),
            );
            None
        }
    }
}

pub(crate) async fn execute_cloud_relay_status_request(
    config_projection: &DaemonConfigProjectionStore,
) -> Result<LocalDaemonResponse, DaemonError> {
    let profile = config_projection
        .snapshot()
        .cloud_relay
        .as_ref()
        .map(cloud_profile_from_persisted);
    Ok(LocalDaemonResponse::CloudRelayStatus { profile })
}

pub(crate) async fn ensure_cloud_relay_connection(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
) -> Result<(), DaemonError> {
    ensure_cloud_relay_connection_replacing(runtime_state, config_projection, None).await
}

/// `refused_token` is a token the relay refused although the kernel still
/// counted it fresh (clock skew, early revocation): it is renewed, not reused.
pub(crate) async fn ensure_cloud_relay_connection_replacing(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    refused_token: Option<&str>,
) -> Result<(), DaemonError> {
    // MP-08 / MP-10 / MP-11: automatic refresh cannot undo a private override.
    // ConnectCloudRelay remains the explicit operation that selects Cloud again.
    if !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(
        &config_projection.snapshot(),
    ) {
        return Ok(());
    }
    migrate_legacy_kernel_profile(runtime_state, config_projection).await?;
    rebind_machine_if_moved(runtime_state, config_projection).await?;
    let config = config_projection.snapshot();
    let Some(profile) = config.cloud_relay.clone() else {
        return Ok(());
    };
    if profile.kernel_unlinked {
        return Err(cloud_kernel_removal_error(
            "renew Cloud relay connection",
            CloudKernelRemoval::Permanent,
        ));
    }
    if !cloud_relay_profile_has_runtime_credentials(&profile) {
        return Ok(());
    }
    let now_ms = crate::session::unix_epoch_ms();
    let refused =
        refused_token.is_some_and(|refused| config.relay_token.as_deref() == Some(refused));
    if !refused && cloud_relay_runtime_token_is_fresh(&config, &profile, now_ms) {
        return Ok(());
    }

    let progress = crate::runtime::stall_watchdog::progress_watch(
        "daemon.relay_client",
        "cloud_relay_token_refresh",
        Duration::from_secs(2),
    );
    progress.stage("request token from Cloud", Duration::from_secs(2));
    let token_subject = cloud_runtime_token_subject(&config, &profile);
    let public_key_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let issued = match issue_cloud_runtime_token(
        &profile,
        &token_subject.subject,
        token_subject.subject_kind,
        CloudRuntimeTokenRequestOptions {
            machine_id: token_subject.machine_id,
            public_key_thumbprint: Some(public_key_thumbprint),
            ..CloudRuntimeTokenRequestOptions::default()
        },
    )
    .await
    {
        Ok(issued) => issued,
        Err(error) => {
            if let Some(removal) =
                record_cloud_kernel_removal(runtime_state, &profile, &error).await?
            {
                return Err(cloud_kernel_removal_error(
                    "renew Cloud relay connection",
                    removal,
                ));
            }
            clear_cloud_profile_if_stale(runtime_state, profile, &error).await?;
            return Err(error);
        }
    };
    let mut updated_profile = profile.clone();
    apply_issued_route(&mut updated_profile, &issued)?;
    progress.stage("install renewed token", Duration::from_secs(2));
    // The connector reads the projection: install there first, off the app lock. The durable
    // write follows on its own task, so a slow disk under the app lock cannot stall presence.
    // The save is accepted against what the app and the disk still carry, not against a
    // projected profile that already shows an earlier unsaved renewal.
    let cloud_store_url = parse_advertised_store_url(issued.store_url.as_deref());
    config_projection.install_cloud_relay_renewal(
        &config,
        updated_profile.clone(),
        issued.token.clone(),
    )?;
    config_projection.set_cloud_store_url(&updated_profile, cloud_store_url.clone());
    spawn_renewed_token_save(
        runtime_state.clone(),
        profile,
        updated_profile,
        issued.token,
        cloud_store_url,
    );
    Ok(())
}

/// A plain function, so the save future is built in its own frame and not in the async renewal's:
/// the renewal runs on small test and worker stacks.
#[inline(never)]
fn spawn_renewed_token_save(
    runtime_state: KernelRuntimeState,
    expected: crate::config::PersistedCloudRelayProfile,
    updated: crate::config::PersistedCloudRelayProfile,
    token: String,
    cloud_store_url: Option<String>,
) {
    tokio::spawn(async move {
        if let Err(error) = runtime_state
            .finish_cloud_relay_renewal(expected, Some((updated.clone(), token)))
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "renewed relay token was not saved",
                serde_json::json!({ "error": error.to_string() }),
            );
            return;
        }
        if let Err(error) = runtime_state
            .persist_cloud_store_url(updated, cloud_store_url)
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "Cloud-advertised Store URL was not saved",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    });
}

pub(crate) async fn execute_connect_cloud_relay_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    relay_state: Arc<RwLock<RelayClientState>>,
    _request: ConnectCloudRelayRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    migrate_legacy_kernel_profile(runtime_state, config_projection).await?;
    rebind_machine_if_moved(runtime_state, config_projection).await?;
    let mut profile = required_cloud_relay_profile(config_projection)?;
    if profile.kernel_unlinked {
        return Err(cloud_kernel_removal_error(
            "connect Cloud relay",
            CloudKernelRemoval::Permanent,
        ));
    }
    let config = config_projection.snapshot();
    let token_subject = cloud_runtime_token_subject(&config, &profile);
    let public_key_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let issued = issue_cloud_runtime_token(
        &profile,
        &token_subject.subject,
        token_subject.subject_kind,
        CloudRuntimeTokenRequestOptions {
            machine_id: token_subject.machine_id,
            public_key_thumbprint: Some(public_key_thumbprint),
            ..CloudRuntimeTokenRequestOptions::default()
        },
    )
    .await;
    let issued = match issued {
        Ok(issued) => issued,
        Err(error) => {
            if let Some(removal) =
                record_cloud_kernel_removal(runtime_state, &profile, &error).await?
            {
                return Err(cloud_kernel_removal_error("connect Cloud relay", removal));
            }
            return Err(error);
        }
    };
    let expected = profile.clone();
    apply_issued_route(&mut profile, &issued)?;
    let cloud_store_url = parse_advertised_store_url(issued.store_url.as_deref());
    let profile = runtime_state
        .connect_cloud_relay(expected, profile, issued.token)
        .await?;
    if let Err(error) = runtime_state
        .persist_cloud_store_url(profile.clone(), cloud_store_url)
        .await
    {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "Cloud-advertised Store URL was not saved on connect",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let builtin_store = runtime_state.durable_state_store().clone();
            let builtin_control = runtime_state.app_control().clone();
            let builtin_owner = runtime_state.kernel_owner_user_id();
            let builtin_rt = handle.clone();
            handle.spawn(async move {
                crate::runtime::builtin_apps::ensure_builtin_apps_installed(
                    builtin_store,
                    builtin_control,
                    builtin_owner,
                    builtin_rt,
                )
                .await;
            });
        }
    }
    provider_catalog_projection.invalidate();
    Ok(LocalDaemonResponse::CloudRelayConnected {
        status: projected_relay_status(
            relay_state,
            config_projection.clone(),
            runtime_state.control_capabilities(),
        )
        .await,
        profile: cloud_profile_from_persisted(&profile),
    })
}

pub(crate) async fn execute_issue_cloud_relay_client_token_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: IssueCloudRelayClientTokenRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (profile, token) =
        issue_cloud_relay_client_token(runtime_state, config_projection, request).await?;
    Ok(LocalDaemonResponse::CloudRelayClientTokenIssued { profile, token })
}

pub(crate) async fn execute_resolve_kernel_client_connection_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: ResolveKernelClientConnectionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inventory_stale_after_ms = (config_projection
        .snapshot()
        .relay_heartbeat_ms
        .saturating_mul(2))
    .max(1_000);
    let inventory_is_fresh = remote_relay_inventory_projection
        .is_fresh(crate::session::unix_epoch_ms(), inventory_stale_after_ms);
    let refresh_config = config_projection.clone();
    let refresh_projection = remote_relay_inventory_projection.clone();
    let kernel = resolve_relay_kernel_presence_with_refresh(
        remote_relay_inventory_projection,
        &request,
        inventory_is_fresh,
        KERNEL_CONNECTION_INVENTORY_REFRESH_TIMEOUT,
        || async move {
            refresh_remote_inventory_projection(refresh_config, refresh_projection, None).await
        },
    )
    .await?;
    let connection = kernel_client_connection(
        runtime_state,
        config_projection,
        &kernel,
        request.client_id.clone(),
        request.session_id.clone(),
        request.public_key_thumbprint.clone(),
    )
    .await?;
    Ok(LocalDaemonResponse::KernelClientConnectionResolved { connection })
}

/// How a client reaches `kernel`: the hosted relay with a fresh key-bound token,
/// or the configured self-hosted relay. Shared by terminals and the machine gateway.
pub(crate) async fn kernel_client_connection(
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

fn terminal_client_issuance<'a>(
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

pub(crate) fn require_cloud_relay_token_key_binding(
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

async fn resolve_relay_kernel_presence_with_refresh<F, Fut>(
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: &ResolveKernelClientConnectionRequest,
    inventory_is_fresh: bool,
    refresh_timeout: Duration,
    refresh: F,
) -> Result<chariox_relay::protocol::RelayKernelPresence, DaemonError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), DaemonError>>,
{
    validate_relay_kernel_reference(request)?;
    if inventory_is_fresh {
        if let Some(kernel) =
            find_relay_kernel_presence(remote_relay_inventory_projection, request)?
        {
            return Ok(kernel);
        }
    }
    timeout(refresh_timeout, refresh())
        .await
        .map_err(|_| DaemonError::LocalTransport {
            operation: "kernel client connection resolve",
            message: format!(
                "relay inventory refresh timed out after {} ms",
                refresh_timeout.as_millis()
            ),
        })??;
    find_relay_kernel_presence(remote_relay_inventory_projection, request)?
        .ok_or_else(|| missing_relay_kernel_error(request.kernel_ref.trim()))
}

fn validate_relay_kernel_reference(
    request: &ResolveKernelClientConnectionRequest,
) -> Result<(), DaemonError> {
    let kernel_ref = request.kernel_ref.trim();
    if kernel_ref.is_empty() || kernel_ref == "local" {
        return Err(DaemonError::LocalTransport {
            operation: "kernel client connection resolve",
            message: "remote kernel selection is empty".to_string(),
        });
    }
    Ok(())
}

fn find_relay_kernel_presence(
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: &ResolveKernelClientConnectionRequest,
) -> Result<Option<chariox_relay::protocol::RelayKernelPresence>, DaemonError> {
    let kernel_ref = request.kernel_ref.trim();
    let machine_ref = request
        .machine_ref
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "local");
    let (_, kernels) = remote_relay_inventory_projection.snapshot();
    let mut matches: Vec<_> = kernels
        .into_iter()
        .filter(|kernel| {
            kernel.kernel_id == kernel_ref
                || kernel.relay_alias.as_deref() == Some(kernel_ref)
                || kernel.kernel_alias.as_deref() == Some(kernel_ref)
        })
        .filter(|kernel| {
            machine_ref.is_none_or(|machine_ref| {
                kernel.machine_id == machine_ref
                    || kernel.machine_alias.as_deref() == Some(machine_ref)
                    || kernel.relay_alias.as_deref() == Some(machine_ref)
                    || kernel.kernel_alias.as_deref() == Some(machine_ref)
            })
        })
        .collect();
    if matches.is_empty() {
        return Ok(None);
    }
    if matches.len() > 1 {
        return Err(DaemonError::LocalTransport {
            operation: "kernel client connection resolve",
            message: format!("kernel `{kernel_ref}` is ambiguous in the reachable relay inventory"),
        });
    }
    Ok(Some(matches.remove(0)))
}

fn missing_relay_kernel_error(kernel_ref: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "kernel client connection resolve",
        message: format!("kernel `{kernel_ref}` is not present in the reachable relay inventory"),
    }
}

fn relay_kernel_target_alias(kernel: &chariox_relay::protocol::RelayKernelPresence) -> String {
    kernel
        .relay_alias
        .clone()
        .or_else(|| kernel.kernel_alias.clone())
        .unwrap_or_else(|| kernel.kernel_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn automatic_cloud_refresh_keeps_an_explicit_private_relay() {
        // MP-08 / MP-10 / MP-11: retained enrollment does not select the transport;
        // only an explicit ConnectCloudRelay does.
        let root = crate::test_support::TestWorktree::new("private-relay-refresh");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        config.relay_url = Some("ws://operator-relay:49100".into());
        config.relay_token = Some("synthetic-private-transport".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(),
            relay_url: "wss://cloud-relay".into(),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        });
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let projection = app.config_projection_store();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        ensure_cloud_relay_connection(&router.runtime_state(), &projection)
            .await
            .unwrap();
        let after = projection.snapshot();
        assert_eq!(after.relay_url, config.relay_url);
        assert_eq!(after.relay_token, config.relay_token);
    }

    #[tokio::test]
    async fn retained_profile_private_connection_keeps_operator_transport() {
        // MP-08 / MP-10 / MP-11: a discovered private peer cannot pivot to Cloud.
        let mut config = crate::config::DaemonConfig::for_tests();
        let root = std::env::temp_dir().join(format!(
            "chariox-loginux-review-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.relay_url = Some("ws://operator-relay:49100".into());
        config.relay_token = Some("synthetic-private-transport".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(),
            relay_url: "wss://cloud-relay".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        });
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let projection = app.config_projection_store();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let inventory = RemoteRelayInventoryProjectionStore::default();
        inventory.update(Default::default(), vec![kernel()]);
        let response = execute_resolve_kernel_client_connection_request(
            &router.runtime_state(),
            &projection,
            &inventory,
            request(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::KernelClientConnectionResolved { connection } = response else {
            panic!("expected resolved connection")
        };
        assert_eq!(connection.relay_url, config.relay_url.unwrap());
        assert_eq!(connection.relay_token, config.relay_token.unwrap());
        assert_eq!(connection.token_expires_at, None);
        assert_eq!(connection.kernel_id.as_deref(), Some("kernel-new"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn private_relay_terminals_never_receive_the_kernel_relay_token() {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(private_relay_terminal_resolve())
            })
            .unwrap()
            .join()
            .unwrap();
    }

    async fn private_relay_terminal_resolve() {
        // MP-08 / MP-10 / MP-11: a paired terminal keeps its own grant; only the
        // local operator may resolve a pivot that reuses the kernel credential.
        use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
        for retained_profile in [false, true] {
            let root = std::env::temp_dir().join(format!(
                "chariox-loginuxsec-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let mut config = crate::config::DaemonConfig::for_tests();
            config.user_config.state.path = Some(root.join("state.db").display().to_string());
            config.relay_url = Some("ws://operator-relay:49100".into());
            config.relay_token = Some("synthetic-kernel-credential".into());
            if retained_profile {
                config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
                    api_url: "http://127.0.0.1:1".into(),
                    relay_url: "wss://cloud-relay".into(),
                    user_id: "cloud-owner".into(),
                    realm_id: "cloud-realm".into(),
                    kernel_credential: Some("synthetic-enrollment".into()),
                    ..Default::default()
                });
            }
            let app = crate::app::DaemonApp::bootstrap(config).unwrap();
            app.remote_relay_inventory_projection_store()
                .update(Default::default(), vec![kernel()]);
            let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                1,
            );
            let request =
                crate::local::LocalDaemonRequest::ResolveKernelClientConnection(request());
            for (user_id, realm_id) in [
                (crate::session::DEFAULT_LOCAL_USER_ID, None),
                ("cloud-owner", Some("cloud-realm")),
            ] {
                // The same caller shape as private-relay terminal admission.
                let mut caller = KernelCaller::for_relay_request(None);
                caller.caller_id = "client-1".into();
                caller.client_id = Some("client-1".into());
                caller.user_id = Some(user_id.into());
                caller.realm_id = realm_id.map(Into::into);
                caller.public_key_thumbprint = Some("terminal-thumbprint".into());
                caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
                let command = KernelCommand::from_local_request_with_caller(
                    "relay-resolve",
                    KernelCommandSource::RelayClient,
                    caller,
                    None,
                    None,
                    &request,
                );
                let response = router.dispatch(command, request.clone()).await;
                assert!(!format!("{response:?}").contains("synthetic-kernel-credential"));
                assert!(response.is_err(), "terminal pivot must be refused");
            }
            let local = router
                .dispatch(
                    KernelCommand::from_local_request("local-resolve", None, None, &request),
                    request,
                )
                .await
                .unwrap();
            let LocalDaemonResponse::KernelClientConnectionResolved { connection } = local else {
                panic!("expected resolved connection")
            };
            assert_eq!(connection.relay_url, "ws://operator-relay:49100");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn keyed_terminal_renewal_keeps_the_requested_subject_without_repairing_it() {
        let mut profile = crate::config::PersistedCloudRelayProfile {
            client_id: Some("kernel-login-client".into()),
            ..Default::default()
        };
        let request = IssueCloudRelayClientTokenRequest {
            target_daemon_alias: "kernel-target".into(),
            client_id: "paired-terminal".into(),
            session_id: Some("session-target".into()),
            public_key_thumbprint: Some("a".repeat(64)),
        };
        let (subject, options) = terminal_client_issuance(&profile, &request);
        assert_eq!(subject, "paired-terminal");
        assert_eq!(options.ttl_ms, Some(CLOUD_RELAY_CLIENT_TOKEN_TTL_MS));
        assert_eq!(options.session_id.as_deref(), Some("session-target"));
        assert!(!options.pair_account_client);
        // Revocation must be enforced by issuance, never undone by re-pairing.
        profile.client_id = None;
        assert!(
            !terminal_client_issuance(&profile, &request)
                .1
                .pair_account_client
        );
    }

    fn relay_token_with_thumbprint(thumbprint: Option<&str>) -> String {
        use base64::Engine;

        let mut claims = serde_json::Map::new();
        if let Some(thumbprint) = thumbprint {
            claims.insert(
                "public_key_thumbprint".to_string(),
                serde_json::Value::String(thumbprint.to_string()),
            );
        }
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::Value::Object(claims).to_string());
        format!("eyJhbGciOiJub25lIn0.{payload}.signature")
    }

    #[test]
    fn key_bound_cloud_tokens_must_confirm_the_requested_thumbprint() {
        let bound = relay_token_with_thumbprint(Some("cli-thumbprint"));
        assert!(require_cloud_relay_token_key_binding(&bound, "cli-thumbprint").is_ok());

        let foreign = relay_token_with_thumbprint(Some("foreign-thumbprint"));
        assert!(require_cloud_relay_token_key_binding(&foreign, "cli-thumbprint").is_err());

        let unbound = relay_token_with_thumbprint(None);
        assert!(require_cloud_relay_token_key_binding(&unbound, "cli-thumbprint").is_err());
    }

    fn request() -> ResolveKernelClientConnectionRequest {
        ResolveKernelClientConnectionRequest {
            kernel_ref: "kernel-new".to_string(),
            machine_ref: Some("machine-new".to_string()),
            client_id: Some("client-1".to_string()),
            session_id: None,
            public_key_thumbprint: None,
        }
    }

    fn kernel() -> chariox_relay::protocol::RelayKernelPresence {
        chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "kernel-new".to_string(),
            machine_id: "machine-new".to_string(),
            machine_alias: Some("new machine".to_string()),
            relay_alias: None,
            kernel_alias: Some("default".to_string()),
            available_providers: vec!["codex".to_string()],
            provider_accounts: Vec::new(),
            capabilities: vec!["kernel_ws".to_string()],
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "public-key".to_string(),
            local_protocol: None,
            kernel_started_at_ms: None,
        }
    }

    #[tokio::test]
    async fn missing_kernel_connection_resolve_refreshes_inventory_before_failing() {
        let projection = RemoteRelayInventoryProjectionStore::default();
        let refresh_projection = projection.clone();

        let resolved = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            false,
            Duration::from_secs(1),
            || async move {
                refresh_projection.update(Default::default(), vec![kernel()]);
                Ok(())
            },
        )
        .await
        .expect("fresh inventory should resolve the newly registered kernel");

        assert_eq!(resolved.kernel_id, "kernel-new");
        assert_eq!(resolved.machine_id, "machine-new");
    }

    #[tokio::test]
    async fn cached_kernel_connection_resolve_skips_inventory_refresh() {
        let projection = RemoteRelayInventoryProjectionStore::default();
        projection.update(Default::default(), vec![kernel()]);

        let resolved = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            true,
            Duration::from_secs(1),
            || async { panic!("cached kernel must not trigger a relay inventory refresh") },
        )
        .await
        .expect("cached inventory should resolve the kernel");

        assert_eq!(resolved.kernel_id, "kernel-new");
    }

    #[tokio::test]
    async fn stale_cached_kernel_connection_revalidates_inventory() {
        let projection = RemoteRelayInventoryProjectionStore::default();
        projection.update(Default::default(), vec![kernel()]);
        let refresh_projection = projection.clone();

        let error = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            false,
            Duration::from_secs(1),
            || async move {
                refresh_projection.update(Default::default(), Vec::new());
                Ok(())
            },
        )
        .await
        .expect_err("stale cached kernel absent from fresh inventory must not resolve");

        assert!(error
            .to_string()
            .contains("kernel `kernel-new` is not present in the reachable relay inventory"));
    }

    #[tokio::test]
    async fn stale_ambiguous_kernel_connection_refreshes_before_resolving() {
        let projection = RemoteRelayInventoryProjectionStore::default();
        let mut selected_kernel = kernel();
        selected_kernel.kernel_alias = Some("shared".to_string());
        let mut stale_duplicate = selected_kernel.clone();
        stale_duplicate.kernel_id = "kernel-stale".to_string();
        stale_duplicate.machine_id = "machine-stale".to_string();
        projection.update(
            Default::default(),
            vec![selected_kernel.clone(), stale_duplicate],
        );
        let refresh_projection = projection.clone();
        let mut alias_request = request();
        alias_request.kernel_ref = "shared".to_string();
        alias_request.machine_ref = None;

        let resolved = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &alias_request,
            false,
            Duration::from_secs(1),
            || async move {
                refresh_projection.update(Default::default(), vec![selected_kernel]);
                Ok(())
            },
        )
        .await
        .expect("fresh inventory should remove stale alias ambiguity");

        assert_eq!(resolved.kernel_id, "kernel-new");
    }

    #[tokio::test]
    async fn missing_kernel_connection_resolve_preserves_refresh_failure() {
        let projection = RemoteRelayInventoryProjectionStore::default();

        let error = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            false,
            Duration::from_secs(1),
            || async {
                Err(DaemonError::LocalTransport {
                    operation: "remote relay inventory refresh",
                    message: "relay unavailable".to_string(),
                })
            },
        )
        .await
        .expect_err("refresh failure should fail connection resolution");

        assert!(error.to_string().contains("relay unavailable"));
    }

    #[tokio::test]
    async fn missing_kernel_connection_resolve_times_out_refresh() {
        let projection = RemoteRelayInventoryProjectionStore::default();

        let error = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            false,
            Duration::from_millis(1),
            std::future::pending::<Result<(), DaemonError>>,
        )
        .await
        .expect_err("timed out refresh should fail connection resolution");

        assert!(error
            .to_string()
            .contains("relay inventory refresh timed out after 1 ms"));
    }

    #[tokio::test]
    async fn missing_kernel_connection_resolve_reports_fresh_absence() {
        let projection = RemoteRelayInventoryProjectionStore::default();

        let error = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &request(),
            false,
            Duration::from_secs(1),
            || async { Ok(()) },
        )
        .await
        .expect_err("kernel absent from fresh inventory should remain unresolved");

        assert!(error
            .to_string()
            .contains("kernel `kernel-new` is not present in the reachable relay inventory"));
    }

    #[tokio::test]
    async fn invalid_kernel_connection_resolve_skips_inventory_refresh() {
        let projection = RemoteRelayInventoryProjectionStore::default();
        let mut invalid_request = request();
        invalid_request.kernel_ref = "local".to_string();

        let error = resolve_relay_kernel_presence_with_refresh(
            &projection,
            &invalid_request,
            false,
            Duration::from_secs(1),
            || async { panic!("invalid kernel reference must not trigger inventory refresh") },
        )
        .await
        .expect_err("local kernel reference should be rejected");

        assert!(error
            .to_string()
            .contains("remote kernel selection is empty"));
    }
}

#[cfg(test)]
#[path = "cloud_relay_connection_executor/renewal_tests.rs"]
mod renewal_tests;
