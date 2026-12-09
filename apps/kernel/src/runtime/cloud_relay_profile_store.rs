use crate::config::{CloudKernelRemoval, PersistedCloudRelayProfile};
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::{cloud_error_code, is_stale_cloud_link_error};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;

pub(crate) fn required_cloud_relay_profile(
    config_projection: &DaemonConfigProjectionStore,
) -> Result<PersistedCloudRelayProfile, DaemonError> {
    config_projection
        .snapshot()
        .cloud_relay
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "load cloud relay profile",
            message: "cloud relay profile missing; run /relay cloud login first".to_string(),
        })
}

pub(crate) async fn persist_cloud_profile(
    runtime_state: &KernelRuntimeState,
    profile: PersistedCloudRelayProfile,
) -> Result<PersistedCloudRelayProfile, DaemonError> {
    runtime_state
        .persist_cloud_relay_profile(Some(profile.clone()))
        .await?;
    Ok(profile)
}

#[cfg(test)]
pub(crate) async fn clear_cloud_profile(
    runtime_state: &KernelRuntimeState,
) -> Result<(), DaemonError> {
    runtime_state.persist_cloud_relay_profile(None).await?;
    Ok(())
}

pub(crate) async fn clear_cloud_profile_if_stale(
    runtime_state: &KernelRuntimeState,
    profile: PersistedCloudRelayProfile,
    error: &DaemonError,
) -> Result<(), DaemonError> {
    if profile.kernel_removal_pending || !is_stale_cloud_link_error(error) {
        return Ok(());
    }
    runtime_state
        .finish_cloud_relay_renewal(profile, None)
        .await
}

pub(crate) async fn record_cloud_kernel_removal(
    runtime_state: &KernelRuntimeState,
    profile: &PersistedCloudRelayProfile,
    error: &DaemonError,
) -> Result<Option<CloudKernelRemoval>, DaemonError> {
    let removal = match cloud_error_code(error) {
        Some("kernel_removal_pending") => CloudKernelRemoval::Pending,
        Some("kernel_unlinked") => CloudKernelRemoval::Permanent,
        _ => return Ok(None),
    };
    runtime_state
        .mark_cloud_kernel_removal(profile.clone(), removal)
        .await?;
    Ok(Some(removal))
}

/// Upgrade only a previously registered, key-pinned kernel. A shared predecessor
/// is a migration source, never authority to enroll another kernel.
pub(crate) async fn migrate_legacy_kernel_profile(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
) -> Result<(), DaemonError> {
    let config = config_projection.snapshot();
    let Some(mut profile) = config.cloud_relay.clone() else {
        return Ok(());
    };
    if profile.kernel_unlinked || profile.kernel_credential.is_some() {
        return Ok(());
    }
    // The relay-ready child runs before confirmation. Its machine credential
    // belongs to bootstrap and must survive the confirmed-child restart.
    if std::env::var_os(crate::managed_bootstrap::MANAGED_PROVIDER_TOPOLOGY_ENV).is_some()
        || std::env::var_os("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT").is_some()
    {
        return Ok(());
    }
    let credential = profile.machine_credential.as_deref().ok_or_else(|| DaemonError::LocalTransport {
        operation: "migrate kernel Cloud enrollment", message: "legacy human session cannot enroll a kernel; run /cloud link to enroll this kernel independently".into(),
    })?;
    let response: serde_json::Value = crate::runtime::cloud_api_client::post_cloud_json(profile.api_url.clone(), "/auth/kernel/migrate", serde_json::json!({
        "accountId": profile.account_id, "realmId": profile.realm_id,
        "machineId": config.host_machine_id, "kernelId": config.daemon_id,
        "machineCredential": credential,
        "publicKeyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
    })).await?;
    let grant = response
        .get("kernelCredential")
        .and_then(serde_json::Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "migrate kernel Cloud enrollment",
            message: "Cloud migration did not return a kernel credential".into(),
        })?;
    profile.kernel_public_key_thumbprint = Some(
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
    );
    profile.kernel_id = Some(config.daemon_id);
    profile.kernel_credential = Some(grant.to_string());
    profile.machine_id = Some(config.host_machine_id);
    profile.machine_credential = None;
    profile.cloud_session_token = None;
    profile.cloud_session_expires_at_ms = None;
    profile.client_id = None;
    profile.client_alias = None;
    profile.token_expires_at_ms = None;
    persist_cloud_profile(runtime_state, profile).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn pending_managed_bootstrap_preserves_its_machine_credential() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        // Before confirmation there is no ConfirmedManagedKernelRegistration.
        // Exercise the migration entry point with the supervisor's environment.
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "path1");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(),
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: Some("synthetic-managed-machine-credential".into()),
            ..Default::default()
        });
        let expected = config.cloud_relay.clone();
        let app = crate::DaemonApp::bootstrap(config).expect("pending managed kernel boots");
        let projection = app.config_projection_store();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            4,
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(migrate_legacy_kernel_profile(
                &router.runtime_state(),
                &projection,
            ))
            .expect("managed bootstrap must not call the ordinary migration endpoint");
        assert_eq!(projection.snapshot().cloud_relay, expected);
    }
}
